use base64::Engine;
use image::ImageReader;
use std::io::Cursor;

use crate::chromium::EngineError;

/// Decoded BGRA frame ready for zero-copy upload into GPUI's `RenderImage`.
#[derive(Debug, Clone)]
pub struct ViewportFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub seq: u64,
}

impl ViewportFrame {
    /// Decode a base64-encoded JPEG/PNG CDP screencast payload into BGRA8 pixels.
    pub fn decode_base64_to_bgra(base64_data: &str, seq: u64) -> Result<Self, EngineError> {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(base64_data)
            .map_err(|e| EngineError::FrameDecode(e.to_string()))?;
        Self::decode_bytes_to_bgra(&bytes, seq)
    }

    pub fn decode_bytes_to_bgra(bytes: &[u8], seq: u64) -> Result<Self, EngineError> {
        let img = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| EngineError::FrameDecode(e.to_string()))?
            .decode()
            .map_err(|e| EngineError::FrameDecode(e.to_string()))?;

        let mut rgba = img.to_rgba8();
        let (width, height) = rgba.dimensions();

        // GPUI RenderImage expects premultiplied/raw BGRA channel order
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }

        Ok(Self {
            width,
            height,
            bgra: rgba.into_raw(),
            seq,
        })
    }
}
