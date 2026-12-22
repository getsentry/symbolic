use flate2::{Decompress, FlushDecompress};
use goblin::container::Ctx;
use goblin::elf::compression_header::{CompressionHeader, ELFCOMPRESS_ZLIB};
use symbolic_debuginfo_common::{CheckedSize, UntrustedSize};

use super::ELFCOMPRESS_ZSTD;

/// A compressed ELF section with a GNU or standard compression header.
pub struct CompressedSection<'data> {
    declared_size: UntrustedSize,
    payload: Payload<'data>,
}

enum Payload<'data> {
    Zlib(&'data [u8]),
    Zstd(&'data [u8]),
}

impl<'data> CompressedSection<'data> {
    pub fn parse(data: &'data [u8], ctx: Ctx) -> Option<Self> {
        if let Some(data) = data.strip_prefix(b"ZLIB") {
            // The GNU header always stores an eight-byte big-endian size.
            let (size, payload) = data.split_first_chunk::<8>()?;
            return Some(Self {
                declared_size: u64::from_be_bytes(*size).into(),
                payload: Payload::Zlib(payload),
            });
        }

        let header = CompressionHeader::parse(data, 0, ctx).ok()?;
        let data = data.get(CompressionHeader::size(ctx)..)?;
        let payload = match header.ch_type {
            ELFCOMPRESS_ZLIB => Payload::Zlib(data),
            ELFCOMPRESS_ZSTD => Payload::Zstd(data),
            _ => return None,
        };
        Some(Self {
            declared_size: header.ch_size.into(),
            payload,
        })
    }

    pub fn decompress(self, max_size: Option<usize>) -> Option<Vec<u8>> {
        let size = self.declared_size.checked(max_size.unwrap_or(usize::MAX))?;
        self.payload.decode(size)
    }
}

impl Payload<'_> {
    fn decode(self, size: CheckedSize) -> Option<Vec<u8>> {
        let capacity = match self {
            Self::Zlib(_) => size.get(),
            // Keep the bulk decoder's smaller allocation when frame sizes are known.
            Self::Zstd(data) => zstd::bulk::Decompressor::upper_bound(data)
                .map_or(size.get(), |bound| bound.min(size.get())),
        };
        let mut output = Vec::new();
        output.try_reserve_exact(capacity).ok()?;
        // Both decoders use the capacity of the vector as their output bound.
        if output.capacity() > size.get() {
            return None;
        }
        match self {
            Self::Zlib(data) => {
                Decompress::new(true)
                    .decompress_vec(data, &mut output, FlushDecompress::Finish)
                    .ok()?;
            }
            Self::Zstd(data) => {
                zstd::bulk::Decompressor::new()
                    .ok()?
                    .decompress_to_buffer(data, &mut output)
                    .ok()?;
            }
        }
        // A DWARF session keeps the buffer even when the section is shorter than declared.
        output.shrink_to_fit();
        Some(output)
    }
}
