//! Bounded, token-based inspection of `CMap` destinations. PDF whitespace,
//! comments and array-valued ranges are independent of line boundaries.
const MAX_CMAP_BYTES: usize = 16 * 1024 * 1024;

use std::{
    borrow::Cow,
    io::{self, Read, Write},
};

/// Unlike lopdf's general stream decoder, this boundary limits expansion before
/// allocating the decoded stream. Every filter stage has the same ceiling.
pub(crate) fn decode(stream: &lopdf::Stream) -> io::Result<Cow<'_, [u8]>> {
    if stream.content.len() > MAX_CMAP_BYTES {
        return Err(invalid("encoded CMap exceeds 16 MiB"));
    }
    if !stream.dict.has(b"Filter") {
        return Ok(Cow::Borrowed(&stream.content));
    }
    let filters = stream.filters().map_err(io::Error::other)?;
    if filters.len() > 8 {
        return Err(invalid("CMap has too many decoding filters"));
    }
    let parameters = stream.dict.get(b"DecodeParms").ok();
    let mut data = Cow::Borrowed(stream.content.as_slice());
    for (index, filter) in filters.into_iter().enumerate() {
        let parameters = parameters
            .and_then(|value| match value {
                lopdf::Object::Array(array) => array.get(index),
                value => Some(value),
            })
            .and_then(|value| value.as_dict().ok());
        if parameters
            .and_then(|dict| dict.get(b"Predictor").ok())
            .and_then(|value| value.as_i64().ok())
            .is_some_and(|value| value != 1)
        {
            return Err(invalid(
                "CMap predictor is not supported by bounded inspection",
            ));
        }
        let mut output = BoundedBytes(Vec::new());
        match filter {
            b"FlateDecode" | b"Fl" => {
                let decoder = flate2::read::ZlibDecoder::new(data.as_ref());
                io::copy(&mut decoder.take(MAX_CMAP_BYTES as u64 + 1), &mut output)?;
            }
            b"LZWDecode" | b"LZW" => {
                let early = parameters
                    .and_then(|dict| dict.get(b"EarlyChange").ok())
                    .and_then(|value| value.as_i64().ok())
                    .unwrap_or(1);
                let mut decoder = if early == 1 {
                    weezl::decode::Decoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8)
                } else if early == 0 {
                    weezl::decode::Decoder::new(weezl::BitOrder::Msb, 8)
                } else {
                    return Err(invalid("invalid CMap LZW EarlyChange"));
                };
                decoder
                    .into_stream(&mut output)
                    .decode_all(data.as_ref())
                    .status
                    .map_err(io::Error::other)?;
            }
            b"ASCII85Decode" | b"A85" => decode_ascii85(&data, &mut output)?,
            b"ASCIIHexDecode" | b"AHx" => {
                let mut high = None;
                for byte in data.iter().copied().take_while(|byte| *byte != b'>') {
                    if pdf_whitespace(byte) {
                        continue;
                    }
                    let digit = char::from(byte)
                        .to_digit(16)
                        .ok_or_else(|| invalid("invalid CMap ASCII hex digit"))?
                        as u8;
                    if let Some(high) = high.take() {
                        output.write_all(&[high * 16 + digit])?;
                    } else {
                        high = Some(digit);
                    }
                }
                if let Some(high) = high {
                    output.write_all(&[high * 16])?;
                }
            }
            _ => return Err(invalid("unsupported CMap decoding filter")),
        }
        data = Cow::Owned(output.0);
    }
    Ok(data)
}

fn pdf_whitespace(byte: u8) -> bool {
    matches!(byte, 0 | 9 | 10 | 12 | 13 | 32)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

struct BoundedBytes(Vec<u8>);
impl Write for BoundedBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_CMAP_BYTES - self.0.len() {
            return Err(invalid("decoded CMap exceeds 16 MiB"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn decode_ascii85(data: &[u8], output: &mut BoundedBytes) -> io::Result<()> {
    let mut tuple = 0_u64;
    let mut count = 0;
    let mut bytes = data.iter().copied().filter(|byte| !pdf_whitespace(*byte));
    while let Some(byte) = bytes.next() {
        match byte {
            b'~' if bytes.next() == Some(b'>') => break,
            b'z' if count == 0 => output.write_all(&[0; 4])?,
            b'!'..=b'u' => {
                tuple = tuple * 85 + u64::from(byte - b'!');
                count += 1;
                if count == 5 {
                    let value = u32::try_from(tuple)
                        .map_err(|_| invalid("overflowing CMap ASCII85 tuple"))?;
                    output.write_all(&value.to_be_bytes())?;
                    tuple = 0;
                    count = 0;
                }
            }
            _ => return Err(invalid("invalid CMap ASCII85 digit")),
        }
    }
    if count == 1 {
        return Err(invalid("truncated CMap ASCII85 tuple"));
    }
    if count > 1 {
        let length = count - 1;
        for _ in count..5 {
            tuple = tuple * 85 + 84;
        }
        let value = u32::try_from(tuple).map_err(|_| invalid("overflowing CMap ASCII85 tuple"))?;
        output.write_all(&value.to_be_bytes()[..length])?;
    }
    Ok(())
}

enum Token<'a> {
    Word(&'a [u8]),
    Hex(usize),
    Open,
    Close,
}

struct Tokens<'a> {
    remaining: &'a [u8],
}
impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            self.remaining = self.remaining.trim_ascii_start();
            while self.remaining.first() == Some(&0) {
                self.remaining = self.remaining[1..].trim_ascii_start();
            }
            if self.remaining.first() == Some(&b'%') {
                let end = self
                    .remaining
                    .iter()
                    .position(|b| matches!(b, b'\n' | b'\r'))
                    .unwrap_or(self.remaining.len());
                self.remaining = &self.remaining[end..];
            } else {
                break;
            }
        }
        let (&first, tail) = self.remaining.split_first()?;
        match first {
            b'[' | b']' => {
                self.remaining = tail;
                Some(if first == b'[' {
                    Token::Open
                } else {
                    Token::Close
                })
            }
            b'<' if tail.first() != Some(&b'<') => {
                let end = tail.iter().position(|b| *b == b'>').unwrap_or(tail.len());
                let digits = tail[..end].iter().filter(|b| b.is_ascii_hexdigit()).count();
                self.remaining = &tail[(end + 1).min(tail.len())..];
                Some(Token::Hex(digits.div_ceil(2)))
            }
            b'<' | b'>' => {
                self.remaining = tail;
                Some(Token::Word(&[]))
            }
            _ => {
                let len = self
                    .remaining
                    .iter()
                    .position(|b| {
                        b.is_ascii_whitespace() || matches!(b, 0 | b'<' | b'>' | b'[' | b']' | b'%')
                    })
                    .unwrap_or(self.remaining.len())
                    .max(1);
                let word = &self.remaining[..len];
                self.remaining = &self.remaining[len..];
                Some(Token::Word(word))
            }
        }
    }
}

pub(crate) fn maximum_mapping_bytes(data: &[u8]) -> usize {
    if data.len() > MAX_CMAP_BYTES {
        return usize::MAX;
    }
    let mut source_tokens = 0;
    let mut fields = 0;
    let mut array = false;
    let mut maximum = 0;
    for token in (Tokens { remaining: data }) {
        match token {
            Token::Word(b"beginbfchar") => {
                source_tokens = 1;
                fields = 0;
                array = false;
            }
            Token::Word(b"beginbfrange") => {
                source_tokens = 2;
                fields = 0;
                array = false;
            }
            Token::Word(b"endbfchar" | b"endbfrange") => {
                source_tokens = 0;
                fields = 0;
                array = false;
            }
            Token::Hex(bytes) if source_tokens > 0 => {
                if fields == source_tokens {
                    maximum = maximum.max(bytes);
                    if !array {
                        fields = 0;
                    }
                } else {
                    fields += 1;
                }
            }
            Token::Open if source_tokens == 2 && fields == 2 => array = true,
            Token::Close if array => {
                array = false;
                fields = 0;
            }
            _ => {}
        }
    }
    maximum
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compressed_maps_are_bounded_before_full_expansion() {
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        for _ in 0..=MAX_CMAP_BYTES / 4096 {
            encoder.write_all(&[b' '; 4096]).unwrap();
        }
        let stream = lopdf::Stream::new(
            lopdf::dictionary! { "Filter" => "FlateDecode" },
            encoder.finish().unwrap(),
        );
        assert!(
            decode(&stream)
                .unwrap_err()
                .to_string()
                .contains("exceeds 16 MiB")
        );
    }

    #[test]
    fn legal_compressed_map_and_ascii_filters_are_decoded() {
        let expected = b"1 beginbfchar <01><0041> endbfchar";
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(expected).unwrap();
        let stream = lopdf::Stream::new(
            lopdf::dictionary! { "Filter" => "FlateDecode" },
            encoder.finish().unwrap(),
        );
        assert_eq!(decode(&stream).unwrap().as_ref(), expected);
        let hex = lopdf::Stream::new(
            lopdf::dictionary! { "Filter" => "ASCIIHexDecode" },
            b"00 4\0a 4>".to_vec(),
        );
        assert_eq!(decode(&hex).unwrap().as_ref(), [0, 0x4a, 0x40]);
        let ascii85 = lopdf::Stream::new(
            lopdf::dictionary! { "Filter" => "ASCII85Decode" },
            b"87cURD]j7BEbo80~>".to_vec(),
        );
        assert_eq!(decode(&ascii85).unwrap().as_ref(), b"Hello world!");
    }
    #[test]
    fn whitespace_comments_and_multiple_mappings_per_line() {
        assert_eq!(
            maximum_mapping_bytes(
                b"2 beginbfchar <01>\n<00 41 00 42> <02> % comment\n <0043> endbfchar"
            ),
            4
        );
        assert_eq!(
            maximum_mapping_bytes(
                b"2 beginbfrange <01><02>[<0041>\n<0042 0043>] <03> <04> <0044> endbfrange"
            ),
            4
        );
        assert_eq!(
            maximum_mapping_bytes(
                b"% beginbfchar <01><00410042>\n1 beginbfchar <01><0041> endbfchar"
            ),
            2
        );
    }
    #[test]
    fn giant_destination_cannot_hide_on_a_begin_line() {
        let data = format!("1 beginbfchar <01> <{}> endbfchar", "00 41 ".repeat(300));
        assert_eq!(maximum_mapping_bytes(data.as_bytes()), 600);
    }
}
