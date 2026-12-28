//! Zstandard decompression, including frames which select a dictionary.

use crate::{Result, invalid};
use ruzstd::decoding::{Dictionary, FrameDecoder, StreamingDecoder};
use std::io::Read;

/// A reusable Zstandard decoder. Dictionaries added to it are retained and
/// selected from the dictionary ID in each frame.
pub struct Decoder {
    inner: FrameDecoder,
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            inner: FrameDecoder::new(),
        }
    }

    /// Parses and installs a Zstandard dictionary.
    pub fn add_dictionary(&mut self, raw: &[u8]) -> Result<u32> {
        let dictionary = Dictionary::decode_dict(raw)
            .map_err(|error| invalid("zstd dictionary", error.to_string()))?;
        let id = dictionary.id;
        self.inner
            .add_dict(dictionary)
            .map_err(|error| invalid("zstd dictionary", error.to_string()))?;
        Ok(id)
    }

    /// Decompresses one Zstandard frame, using an installed dictionary when
    /// its header requests one.
    pub fn decode(&mut self, compressed: &[u8]) -> Result<Vec<u8>> {
        let mut stream = StreamingDecoder::new_with_decoder(compressed, &mut self.inner)
            .map_err(|error| invalid("zstd", error.to_string()))?;
        let mut output = Vec::new();
        stream
            .read_to_end(&mut output)
            .map_err(|error| invalid("zstd", format!("decompressing frame: {error}")))?;
        Ok(output)
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_raw_block_frame() {
        let frame = b"\x28\xb5\x2f\xfd\x20\x05\x29\x00\x00hello";
        assert_eq!(Decoder::new().decode(frame).unwrap(), b"hello");
    }
}
