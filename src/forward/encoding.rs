use std::io::{self, BufRead, Read};
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::{Buf, Bytes};
use flate2::bufread::{MultiGzDecoder, ZlibDecoder};
use hyper::body::{Body, Frame, Incoming};

#[derive(Default)]
struct Input {
    chunk: Bytes,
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

enum Decoder {
    Gzip(MultiGzDecoder<Input>),
    Deflate(ZlibDecoder<Input>),
}

impl Decoder {
    fn input(&mut self) -> &mut Input {
        match self {
            Self::Gzip(decoder) => decoder.get_mut(),
            Self::Deflate(decoder) => decoder.get_mut(),
        }
    }

    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Gzip(decoder) => decoder.read(into),
            Self::Deflate(decoder) => decoder.read(into),
        }
    }
}

pub(crate) struct Decoded {
    body: Incoming,
    decoder: Decoder,
}

impl Decoded {
    pub(crate) fn new(coding: &[u8], body: Incoming) -> Option<Self> {
        let input = Input::default();
        let decoder = if coding.eq_ignore_ascii_case(b"gzip") || coding.eq_ignore_ascii_case(b"x-gzip") {
            Decoder::Gzip(MultiGzDecoder::new(input))
        } else if coding.eq_ignore_ascii_case(b"deflate") {
            Decoder::Deflate(ZlibDecoder::new(input))
        } else {
            return None;
        };
        Some(Self { body, decoder })
    }

    pub(crate) fn poll_frame(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        let mut output = [0; 16 * 1024];
        match self.decoder.read(&mut output) {
            Ok(0) => return Poll::Ready(None),
            Ok(len) => return Poll::Ready(Some(Ok(Frame::data(Bytes::copy_from_slice(&output[..len]))))),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock && !self.decoder.input().eof => {}
            Err(error) => return Poll::Ready(Some(Err(error))),
        }
        match ready!(Pin::new(&mut self.body).poll_frame(cx)) {
            Some(Ok(frame)) => {
                if let Ok(chunk) = frame.into_data() {
                    self.decoder.input().chunk = chunk;
                }
            }
            Some(Err(error)) => return Poll::Ready(Some(Err(io::Error::other(error)))),
            None => self.decoder.input().eof = true,
        }
        // 即使一个压缩块还解不出正文，收到原始字节也要刷新上游空闲计时。
        Poll::Ready(Some(Ok(Frame::data(Bytes::new()))))
    }
}
