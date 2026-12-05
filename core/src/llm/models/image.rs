//! Validated image input. Formats are those every supported provider accepts.

use std::{fmt, sync::Arc};

/// An image whose format was detected from its bytes. Build it with
/// [`ImageInput::from_bytes`]; clones share the bytes.
#[derive(Clone, PartialEq)]
pub struct ImageInput {
    media_type: ImageMediaType,
    data: Arc<[u8]>,
}

impl ImageInput {
    /// Core-wide upper bound on one image, independent of provider limits.
    pub const MAX_BYTES: usize = 20 * 1024 * 1024;

    /// Detect the format from magic bytes; file names and extensions are never trusted.
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, ImageError> {
        if data.is_empty() {
            return Err(ImageError::Empty);
        }
        if data.len() > Self::MAX_BYTES {
            return Err(ImageError::TooLarge);
        }
        let media_type = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            ImageMediaType::Png
        } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
            ImageMediaType::Jpeg
        } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
            ImageMediaType::Gif
        } else if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
            ImageMediaType::Webp
        } else {
            return Err(ImageError::UnsupportedFormat);
        };
        Ok(Self {
            media_type,
            data: data.into(),
        })
    }

    pub fn media_type(&self) -> ImageMediaType {
        self.media_type
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageMediaType {
    Png,
    Jpeg,
    Gif,
    Webp,
}

impl ImageMediaType {
    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }
}

/// Safe to display: never contains image content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageError {
    Empty,
    UnsupportedFormat,
    TooLarge,
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Empty => "The image is empty.",
            Self::UnsupportedFormat => "The image must be PNG, JPEG, GIF or WebP.",
            Self::TooLarge => "The image exceeds the 20 MiB limit.",
        })
    }
}

impl std::error::Error for ImageError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_is_detected_from_magic_bytes() {
        for (bytes, expected) in [
            (&b"\x89PNG\r\n\x1a\nrest"[..], ImageMediaType::Png),
            (&[0xFF, 0xD8, 0xFF, 0xE0, 0x00][..], ImageMediaType::Jpeg),
            (&b"GIF87a...."[..], ImageMediaType::Gif),
            (&b"GIF89a...."[..], ImageMediaType::Gif),
            (&b"RIFF\x10\x00\x00\x00WEBPVP8 "[..], ImageMediaType::Webp),
        ] {
            let image = ImageInput::from_bytes(bytes.to_vec()).unwrap();
            assert_eq!(image.media_type(), expected);
            assert_eq!(image.data(), bytes);
        }
    }

    #[test]
    fn invalid_images_are_rejected() {
        assert_eq!(ImageInput::from_bytes(vec![]), Err(ImageError::Empty));
        for bytes in [
            &b"not an image"[..],
            b"RIFF\x10\x00\x00\x00WAVE",
            b"\x89PNG",
        ] {
            assert_eq!(
                ImageInput::from_bytes(bytes.to_vec()),
                Err(ImageError::UnsupportedFormat)
            );
        }
        let mut oversized = b"\x89PNG\r\n\x1a\n".to_vec();
        oversized.resize(ImageInput::MAX_BYTES + 1, 0);
        assert_eq!(ImageInput::from_bytes(oversized), Err(ImageError::TooLarge));
    }
}
