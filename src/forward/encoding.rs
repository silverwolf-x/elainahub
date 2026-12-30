//! 上游回复的压缩：向上游要哪些编码，收到后怎么解开。要读正文的地方都从 `decode` 拿明文。
//! 时间 O(压缩前后的字节)。空间是解码器的窗口加一块输出，和正文多长无关：读的人要一块才解一块。
use std::io::{self, BufRead, Read};
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::{Buf, Bytes, BytesMut};
use flate2::bufread::{DeflateDecoder, MultiGzDecoder, ZlibDecoder};
use hyper::body::{Body, Frame, Incoming};
use hyper::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH, HeaderMap, HeaderValue, RANGE};
use hyper::http::response::Parts;
use hyper::StatusCode;
use zstd_safe::{DCtx, DParameter, InBuffer, OutBuffer};

use crate::forward::relay::Source;

/// 网关会解的编码。客户端写 `*` 时按这个次序要。
const CODINGS: [&str; 3] = ["zstd", "gzip", "deflate"];
/// 上游最多叠几层。
const MAX_LAYERS: usize = 2;
/// 8 MiB，`Content-Encoding: zstd` 的窗口上限。https://www.rfc-editor.org/rfc/rfc9659
const WINDOW_LOG: u32 = 23;
const OUTPUT: usize = 16 * 1024;

/// `q=0`，也就是明说不要。
pub(crate) fn refused(params: &str) -> bool {
    params.split(';').filter_map(|part| part.split_once('=')).any(|(key, value)| {
        key.trim().eq_ignore_ascii_case("q") && value.trim().parse::<f32>().is_ok_and(|q| q == 0.0)
    })
}

/// 向上游要的编码：客户端要的里面网关会解的，写法、先后和优先级照抄。一种都没有就要不压缩的。
/// 分段下载的范围按压缩后的字节算，解不了，也要不压缩的。
pub(crate) fn accepted(client: &HeaderMap) -> HeaderValue {
    let values = client.get_all(ACCEPT_ENCODING);
    let items = || {
        let text = values.iter().filter_map(|value| value.to_str().ok());
        text.flat_map(|text| text.split(',')).map(str::trim).filter(|item| !item.is_empty())
            .map(|item| (item, item.split_once(';').map_or((item, ""), |(name, params)| (name.trim_end(), params))))
    };
    let mut wanted = String::new();
    let mut add = |item: &str, params: &str| {
        for part in [if wanted.is_empty() { "" } else { ", " }, item, if params.is_empty() { "" } else { ";" }, params] {
            wanted.push_str(part);
        }
    };
    let (mut whole, mut compressed) = (values.iter().count() == 1, false);
    for (item, (name, params)) in items() {
        let known = CODINGS.iter().any(|coding| name.eq_ignore_ascii_case(coding));
        if refused(params) || !(known || name == "*" || name.eq_ignore_ascii_case("identity")) {
            whole = false;
        } else if name == "*" {
            whole = false;
            for coding in CODINGS {
                if !items().any(|(_, (name, _))| name.eq_ignore_ascii_case(coding)) {
                    add(coding, params);
                    compressed = true;
                }
            }
        } else {
            add(item, "");
            compressed |= known;
        }
    }
    let plain = HeaderValue::from_static("identity");
    if !compressed || client.contains_key(RANGE) {
        return plain;
    }
    match values.iter().next() {
        Some(value) if whole => value.clone(),
        _ => HeaderValue::from_str(&wanted).unwrap_or(plain),
    }
}

fn codings(headers: &HeaderMap) -> impl Iterator<Item = &[u8]> {
    headers.get_all(CONTENT_ENCODING).iter().flat_map(|value| value.as_bytes().split(|byte| *byte == b','))
        .map(<[u8]>::trim_ascii).filter(|coding| !coding.is_empty() && !coding.eq_ignore_ascii_case(b"identity"))
}

/// 正文还是压缩的。`decode` 之后仍是这样，就是网关解不了。
pub(crate) fn encoded(headers: &HeaderMap) -> bool {
    codings(headers).next().is_some()
}

/// 把上游的正文换成明文，头也跟着改。解不了的原样留着。
pub(crate) fn decode(head: &mut Parts, body: Incoming) -> Source {
    let body = Source::Http(body);
    if head.status == StatusCode::PARTIAL_CONTENT {
        return body;
    }
    let decoders: Option<Vec<_>> = codings(&head.headers).take(MAX_LAYERS + 1).map(Decoder::new).collect();
    let Some(decoders) = decoders.filter(|all| (1..=MAX_LAYERS).contains(&all.len())) else { return body };
    head.headers.remove(CONTENT_ENCODING);
    head.headers.remove(CONTENT_LENGTH);
    // 写在后面的是最外层。
    decoders.into_iter().rev().fold(body, |body, decoder| {
        Source::Decoded(Box::new(Decoded { body, decoder, output: BytesMut::new() }))
    })
}

/// 刚收到、还没解的一块。空了就回 `WouldBlock`，解码器停在原处等下一块。
#[derive(Default)]
struct Input {
    chunk: Bytes,
    started: bool,
    eof: bool,
}

impl Read for Input {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.fill_buf()?;
        let len = into.len().min(self.chunk.len());
        self.chunk.copy_to_slice(&mut into[..len]);
        Ok(len)
    }
}

impl BufRead for Input {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.chunk.is_empty() && !self.eof {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(&self.chunk)
    }

    fn consume(&mut self, len: usize) {
        self.chunk.advance(len);
    }
}

struct Zstd {
    decoder: DCtx<'static>,
    input: Input,
    /// 这一帧还没完。
    open: bool,
    /// 上次写满了，解码器里可能还有。
    full: bool,
}

impl Zstd {
    fn new() -> Option<Self> {
        let mut decoder = DCtx::try_create()?;
        decoder.set_parameter(DParameter::WindowLogMax(WINDOW_LOG)).ok()?;
        Some(Self { decoder, input: Input::default(), open: false, full: false })
    }

    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        loop {
            if !(self.open && self.full) && self.input.fill_buf()?.is_empty() {
                return if self.open { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(0) };
            }
            let mut input = InBuffer::around(&self.input.chunk);
            let mut output = OutBuffer::around(&mut *into);
            let left = self.decoder.decompress_stream(&mut output, &mut input)
                .map_err(|code| io::Error::new(io::ErrorKind::InvalidData, zstd_safe::get_error_name(code)))?;
            let (read, written) = (input.pos(), output.pos());
            self.input.consume(read);
            self.open = left != 0;
            self.full = written == into.len();
            if written != 0 {
                return Ok(written);
            }
        }
    }
}

enum Decoder {
    Gzip(MultiGzDecoder<Input>),
    /// 标准是 zlib 格式，也有上游发裸的 DEFLATE。看第一个字节才知道，做法来自 AxonHub 和 CLIProxyAPI。
    Deflate(Input),
    Zlib(ZlibDecoder<Input>),
    Raw(DeflateDecoder<Input>),
    Zstd(Zstd),
}

impl Decoder {
    fn new(coding: &[u8]) -> Option<Self> {
        let is = |name: &str| coding.eq_ignore_ascii_case(name.as_bytes());
        if is("gzip") || is("x-gzip") {
            Some(Self::Gzip(MultiGzDecoder::new(Input::default())))
        } else if is("deflate") {
            Some(Self::Deflate(Input::default()))
        } else if is("zstd") {
            Zstd::new().map(Self::Zstd)
        } else {
            None
        }
    }

    fn input(&mut self) -> &mut Input {
        match self {
            Self::Gzip(decoder) => decoder.get_mut(),
            Self::Deflate(input) => input,
            Self::Zlib(decoder) => decoder.get_mut(),
            Self::Raw(decoder) => decoder.get_mut(),
            Self::Zstd(decoder) => &mut decoder.input,
        }
    }

    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if let Self::Deflate(input) = self {
            let zlib = input.fill_buf()?.first().is_some_and(|byte| byte & 15 == 8);
            let input = std::mem::take(input);
            *self = if zlib { Self::Zlib(ZlibDecoder::new(input)) } else { Self::Raw(DeflateDecoder::new(input)) };
        }
        match self {
            Self::Gzip(decoder) => decoder.read(into),
            Self::Deflate(_) => unreachable!("format was chosen above"),
            Self::Zlib(decoder) => decoder.read(into),
            Self::Raw(decoder) => decoder.read(into),
            Self::Zstd(decoder) => decoder.read(into),
        }
    }
}

pub(crate) struct Decoded {
    body: Source,
    decoder: Decoder,
    /// 解出来的直接切给下游，不再复制。用完再要一块。
    output: BytesMut,
}

impl Decoded {
    /// 不再解，交回上游的正文。
    pub(crate) fn into_body(self) -> Source {
        self.body
    }

    pub(crate) fn poll_frame(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let mut heard = false;
        loop {
            let input = self.decoder.input();
            if input.eof && !input.started {
                return Poll::Ready(None);
            }
            if self.output.is_empty() {
                self.output = BytesMut::zeroed(OUTPUT);
            }
            match self.decoder.read(&mut self.output) {
                Ok(0) if !self.decoder.input().chunk.is_empty() => {
                    let error = io::Error::new(io::ErrorKind::InvalidData, "data after the end of the compressed body");
                    return Poll::Ready(Some(Err(error)));
                }
                Ok(0) if self.decoder.input().eof => return Poll::Ready(None),
                Ok(0) => {}
                Ok(len) => return Poll::Ready(Some(Ok(Frame::data(self.output.split_to(len).freeze())))),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => {
                    let detail = io::Error::new(error.kind(), format!("cannot decompress the upstream body: {error}"));
                    return Poll::Ready(Some(Err(detail)));
                }
            }
            if heard {
                // 即使一个压缩块还解不出正文，收到原始字节也要刷新上游空闲计时。
                return Poll::Ready(Some(Ok(Frame::data(Bytes::new()))));
            }
            match ready!(Pin::new(&mut self.body).poll_frame(cx)?) {
                Some(frame) => {
                    if let Ok(chunk) = frame.into_data() {
                        heard = true;
                        let input = self.decoder.input();
                        input.started |= !chunk.is_empty();
                        input.chunk = chunk;
                    }
                }
                None => self.decoder.input().eof = true,
            }
        }
    }
}
