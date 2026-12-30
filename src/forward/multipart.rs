//! 扫描 multipart 的选路字段。媒体块原样保存，扫描器只保留边界、字段头和模型名。
use std::borrow::Cow;
use std::ops::Range;

use bytes::{Buf, BytesMut};
use memchr::memmem::Finder;

const BAD: &str = "error.multipart_body";
const LIMIT: usize = 16 * 1024;
const MODEL_LIMIT: usize = 4 * 1024;

#[derive(Clone, Copy)]
enum Part {
    Start,
    Headers,
    Data,
    Done,
}

enum Field {
    Model,
    Stream,
    Continuation,
    Other,
}

enum Delimiter {
    More,
    Data,
    Boundary { closing: bool, len: usize },
}

struct Capture {
    field: Field,
    start: usize,
    value: Vec<u8>,
}

pub(crate) struct Form {
    pub(crate) model: Option<(String, Range<usize>)>,
    pub(crate) stream: bool,
}

pub(crate) struct Multipart {
    boundary: Finder<'static>,
    buffer: BytesMut,
    at: usize,
    part: Part,
    capture: Option<Capture>,
    model: Option<(String, Range<usize>)>,
    stream: Option<bool>,
    video: bool,
}

impl Multipart {
    pub(crate) fn from_content_type(content_type: &str) -> Result<Option<Self>, &'static str> {
        let kind = content_type.split(';').next().unwrap_or_default();
        if !kind.trim().eq_ignore_ascii_case("multipart/form-data") {
            return Ok(None);
        }
        let boundary = parameter(content_type, "boundary")?.ok_or(BAD)?;
        let valid = (1..=70).contains(&boundary.len()) && !boundary.ends_with(' ')
            && boundary.bytes().all(|b| b.is_ascii_alphanumeric() || b"'()+_,-./:=? ".contains(&b));
        if !valid {
            return Err(BAD);
        }
        Ok(Some(Self {
            boundary: Finder::new(format!("\r\n--{boundary}").as_bytes()).into_owned(),
            buffer: BytesMut::new(),
            at: 0,
            part: Part::Start,
            capture: None,
            model: None,
            stream: None,
            video: false,
        }))
    }

    pub(super) fn video(mut self) -> Self {
        self.video = true;
        self
    }

    pub(super) fn is_video(&self) -> bool {
        self.video
    }

    pub(crate) fn feed(&mut self, chunk: &[u8]) -> Result<(), &'static str> {
        if matches!(self.part, Part::Done) {
            return Ok(());
        }
        self.buffer.extend_from_slice(chunk);
        self.scan(false)
    }

    pub(crate) fn finish(mut self) -> Result<Form, &'static str> {
        self.scan(true)?;
        if !matches!(self.part, Part::Done) {
            return Err(BAD);
        }
        if self.model.is_none() && !self.video {
            return Err("error.model_field");
        }
        Ok(Form { model: self.model, stream: self.stream.unwrap_or(false) })
    }

    fn consume(&mut self, n: usize) {
        self.buffer.advance(n);
        self.at += n;
    }

    fn scan(&mut self, eof: bool) -> Result<(), &'static str> {
        loop {
            match self.part {
                Part::Start => {
                    let start = &self.boundary.needle()[2..];
                    if self.buffer.len() < start.len() {
                        return Ok(());
                    }
                    let tail = self.buffer.strip_prefix(start).ok_or(BAD)?;
                    let (closing, len) = match delimiter(tail, eof)? {
                        Delimiter::Boundary { closing, len } => (closing, len),
                        Delimiter::More => return Ok(()),
                        Delimiter::Data => return Err(BAD),
                    };
                    self.consume(start.len() + len);
                    self.part = if closing { Part::Done } else { Part::Headers };
                }
                Part::Headers => {
                    let Some(end) = memchr::memmem::find(&self.buffer, b"\r\n\r\n") else {
                        return if self.buffer.len() <= LIMIT { Ok(()) } else { Err(BAD) };
                    };
                    if end > LIMIT {
                        return Err(BAD);
                    }
                    let field = field_of(&self.buffer[..end], self.video)?;
                    self.consume(end + 4);
                    if !matches!(field, Field::Other) {
                        self.capture = Some(Capture { field, start: self.at, value: Vec::new() });
                    }
                    self.part = Part::Data;
                }
                Part::Data => {
                    let width = self.boundary.needle().len();
                    let Some(at) = self.boundary.find(&self.buffer) else {
                        return self.data(self.buffer.len().saturating_sub(width - 1));
                    };
                    self.data(at)?;
                    let tail = &self.buffer[width..];
                    let (closing, len) = match delimiter(tail, eof)? {
                        Delimiter::Boundary { closing, len } => (closing, len),
                        Delimiter::More => return Ok(()),
                        Delimiter::Data => {
                            self.data(1)?;
                            continue;
                        }
                    };
                    self.save_field()?;
                    self.consume(width + len);
                    self.part = if closing { Part::Done } else { Part::Headers };
                }
                Part::Done => {
                    self.buffer.clear();
                    return Ok(());
                }
            }
        }
    }

    fn data(&mut self, n: usize) -> Result<(), &'static str> {
        if let Some(capture) = &mut self.capture {
            let limit = if self.video { 256 } else { MODEL_LIMIT };
            if n > limit - capture.value.len() {
                return Err(BAD);
            }
            capture.value.extend_from_slice(&self.buffer[..n]);
        }
        self.consume(n);
        Ok(())
    }

    fn save_field(&mut self) -> Result<(), &'static str> {
        let Some(capture) = self.capture.take() else { return Ok(()) };
        let value = String::from_utf8(capture.value).map_err(|_| BAD)?;
        match capture.field {
            Field::Model if self.model.is_some() => return Err("attempt.model_twice"),
            Field::Model if value.is_empty() || value.trim() != value || value.chars().any(char::is_control) => {
                return Err("error.model_field");
            }
            Field::Model => self.model = Some((value, capture.start..self.at)),
            Field::Stream if self.stream.is_some() => return Err(BAD),
            Field::Stream => {
                self.stream = Some(match value.as_str() {
                    "true" | "True" => true,
                    "false" | "False" => false,
                    _ => return Err(BAD),
                });
            }
            Field::Continuation => return Err("error.image_edit_continuation"),
            Field::Other => {}
        }
        Ok(())
    }
}

fn delimiter(tail: &[u8], eof: bool) -> Result<Delimiter, &'static str> {
    let closing = tail.starts_with(b"--");
    if tail == b"-" && !eof {
        return Ok(Delimiter::More);
    }
    let flag = if closing { 2 } else { 0 };
    let pad = tail[flag..].iter().take_while(|&&b| matches!(b, b' ' | b'\t')).count();
    if pad > LIMIT {
        return Err(BAD);
    }
    let at = flag + pad;
    match &tail[at..] {
        [] if closing && eof => Ok(Delimiter::Boundary { closing, len: at }),
        [] | [b'\r'] if !eof => Ok(Delimiter::More),
        rest if rest.starts_with(b"\r\n") => Ok(Delimiter::Boundary { closing, len: at + 2 }),
        _ => Ok(Delimiter::Data),
    }
}

fn field_of(headers: &[u8], video: bool) -> Result<Field, &'static str> {
    let text = std::str::from_utf8(headers).map_err(|_| BAD)?;
    let mut disposition = None;
    let mut encoded = false;
    for line in text.split("\r\n") {
        let (header, value) = line.split_once(':').ok_or(BAD)?;
        if header.is_empty() || header.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
            return Err(BAD);
        }
        if header.eq_ignore_ascii_case("content-disposition") && disposition.replace(value.trim()).is_some() {
            return Err(BAD);
        }
        encoded |= header.eq_ignore_ascii_case("content-transfer-encoding");
    }
    let value = disposition.ok_or(BAD)?;
    let kind = value.split(';').next().unwrap_or_default();
    if !kind.trim().eq_ignore_ascii_case("form-data") {
        return Err(BAD);
    }
    let name = parameter(value, "name")?.ok_or(BAD)?;
    if video && name.eq_ignore_ascii_case("client_metadata") {
        return Err("error.video_metadata");
    }
    let field = match name.as_ref() {
        "model" => Field::Model,
        "stream" => Field::Stream,
        "previous_request_id" => Field::Continuation,
        _ if ["model", "stream", "previous_request_id"].iter().any(|key| name.eq_ignore_ascii_case(key)) => return Err(BAD),
        _ => return Ok(Field::Other),
    };
    if encoded || parameter(value, "filename")?.is_some() {
        return Err(BAD);
    }
    Ok(field)
}

fn parameter<'a>(header: &'a str, wanted: &str) -> Result<Option<Cow<'a, str>>, &'static str> {
    let mut rest = header.split_once(';').map_or("", |(_, rest)| rest).trim();
    let mut found = None;
    while !rest.is_empty() {
        let (name, value) = rest.split_once('=').ok_or(BAD)?;
        let name = name.trim();
        let value = value.trim_start();
        if name.is_empty() || name.bytes().any(|b| b == b';' || b.is_ascii_whitespace() || b.is_ascii_control()) {
            return Err(BAD);
        }
        let (value, after) = if let Some(text) = value.strip_prefix('"') {
            let mut escape = false;
            let end = text.char_indices().find_map(|(at, c)| {
                if std::mem::take(&mut escape) { return None }
                escape = c == '\\';
                (c == '"').then_some(at)
            }).ok_or(BAD)?;
            let quoted = &text[..end];
            let decoded = if quoted.contains('\\') {
                let mut chars = quoted.chars();
                Cow::Owned(std::iter::from_fn(move || match chars.next()? {
                    '\\' => chars.next(),
                    c => Some(c),
                }).collect())
            } else {
                Cow::Borrowed(quoted)
            };
            (decoded, text[end + 1..].trim_start())
        } else {
            let end = value.find(';').unwrap_or(value.len());
            (Cow::Borrowed(value[..end].trim_end()), &value[end..])
        };
        if name.eq_ignore_ascii_case(wanted) {
            if found.replace(value).is_some() {
                return Err(BAD);
            }
        } else if name.split_once('*').is_some_and(|(base, _)| base.eq_ignore_ascii_case(wanted)) {
            return Err(BAD);
        }
        rest = if after.is_empty() { "" } else { after.strip_prefix(';').ok_or(BAD)?.trim_start() };
    }
    Ok(found)
}
