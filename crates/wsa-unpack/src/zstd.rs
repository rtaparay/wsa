// WSA-Next © 2026 Marek Wesołowski - wesmar
//! Streaming zstd decoding with a 2 GiB window (port of `Decompress` in
//! `legacy/src/install/Unpack.cpp`).
//!
//! # Decoder choice: `ruzstd` (pure Rust), not the `zstd` crate (C)
//!
//! Releases are compressed with `zstd -19 --long=31` (`scripts/android/package-release.sh`), so a
//! frame may ask for a window of up to 2 GiB (C++: `ZSTD_d_windowLogMax = 31`). Evidence that
//! `ruzstd` 0.9.1 decodes that:
//!
//! - `FrameDecoder::set_max_window_size(u64)` (also `StreamingDecoder::new_with_max_window_size`)
//!   raises the limit, clamped only to the format's maximum `MAX_WINDOW_SIZE = (1 << 41) +
//!   7 * (1 << 38)` (`src/common/mod.rs`); the default is `DEFAULT_MAX_WINDOW_SIZE = 128 MiB`
//!   (`src/decoding/frame_decoder.rs`), too small for `--long=31`, so it is raised here;
//! - the limit is checked against the frame header before any allocation (`check_window_size`
//!   in `FrameDecoderState::new`/`reset`): a hostile header cannot make it allocate more than
//!   [`MAX_WINDOW_SIZE`]. Single-segment frames use their content size as the window, checked
//!   the same way;
//! - its ring buffer reserves the window plus two blocks (`RingBuffer::reserve_amortized`), about
//!   what libzstd allocates for the same frame.
//!
//! What `ruzstd` leaves to the caller and this module does, to behave like libzstd's
//! `ZSTD_decompressStream` loop: concatenated frames, skippable frames, the frame checksum
//! (XXH64, verified here), the declared content size, and "ends too early".
//!
//! Costs of the choice, kept in mind: `ruzstd` decodes slower than libzstd (its README says so;
//! still well above the network rate the installer waits on), and an allocation failure for the
//! window aborts the process instead of returning an error (Rust's global allocator). Swapping in
//! the `zstd` crate would only change this file.

use crate::error::UnpackError;
use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use std::io::{self, BufRead, BufReader, Read};

/// The window releases are compressed with: `--long=31`.
pub const MAX_WINDOW_LOG: u32 = 31;
/// The largest window a frame may ask for (2 GiB), as the C++ allowed (`ZSTD_d_windowLogMax`).
pub const MAX_WINDOW_SIZE: u64 = 1 << MAX_WINDOW_LOG;

/// Input buffer, as the C++ (`ZSTD_DStreamInSize() * 8`, about 1 MiB).
const INPUT_BUFFER: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Between frames: the next one starts, or the input ends.
    NextFrame,
    InFrame,
    Done,
}

/// Decompresses a zstd stream (one or more frames) read from `R`; reading it gives the
/// decompressed bytes. Errors come as `io::Error`s wrapping an [`UnpackError`] (convert with
/// `UnpackError::from`).
pub struct ZstdDecoder<R: Read> {
    source: BufReader<R>,
    decoder: FrameDecoder,
    state: State,
    frames: u64,
    frame_output: u64,
}

impl<R: Read> std::fmt::Debug for ZstdDecoder<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZstdDecoder")
            .field("state", &self.state)
            .field("frames", &self.frames)
            .field("max_window", &self.decoder.max_window_size())
            .finish_non_exhaustive()
    }
}

impl<R: Read> ZstdDecoder<R> {
    /// A decoder that accepts windows up to [`MAX_WINDOW_SIZE`].
    pub fn new(source: R) -> Self {
        Self::with_max_window(source, MAX_WINDOW_SIZE)
    }

    /// A decoder with another window limit (tests, or a smaller memory budget).
    pub fn with_max_window(source: R, max_window: u64) -> Self {
        let mut decoder = FrameDecoder::new();
        decoder.set_max_window_size(max_window);
        Self {
            source: BufReader::with_capacity(INPUT_BUFFER, source),
            decoder,
            state: State::NextFrame,
            frames: 0,
            frame_output: 0,
        }
    }

    /// Frames decoded completely so far (skippable frames included).
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// The input reader.
    pub fn get_ref(&self) -> &R {
        self.source.get_ref()
    }

    pub fn into_inner(self) -> R {
        self.source.into_inner()
    }

    /// Starts the next frame; `false` when the input ended cleanly.
    fn start_frame(&mut self) -> Result<bool, UnpackError> {
        if self.source.fill_buf()?.is_empty() {
            // C++: no input at all is a stream that "ends too early".
            return if self.frames == 0 {
                Err(UnpackError::ZstdTruncated)
            } else {
                Ok(false)
            };
        }
        match self.decoder.reset(&mut self.source) {
            Ok(()) => {
                self.state = State::InFrame;
                self.frame_output = 0;
                Ok(true)
            }
            Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame { length, .. })) => {
                let skipped = io::copy(&mut (&mut self.source).take(u64::from(length)), &mut io::sink())?;
                if skipped != u64::from(length) {
                    return Err(UnpackError::ZstdTruncated);
                }
                self.frames += 1;
                Ok(true)
            }
            Err(e) => Err(map_error(e)),
        }
    }

    /// The frame's last block is decoded and every byte collected: check it, go to the next.
    fn end_frame(&mut self) -> Result<(), UnpackError> {
        if let (Some(stored), Some(computed)) = (
            self.decoder.get_checksum_from_data(),
            self.decoder.get_calculated_checksum(),
        ) && stored != computed
        {
            return Err(UnpackError::Zstd(format!(
                "checksum {computed:08x} instead of {stored:08x}"
            )));
        }
        let declared = self.decoder.content_size();
        if declared != 0 && declared != self.frame_output {
            return Err(UnpackError::Zstd(format!(
                "{} bytes instead of the {declared} the frame declares",
                self.frame_output
            )));
        }
        self.frames += 1;
        self.state = State::NextFrame;
        Ok(())
    }

    fn read_inner(&mut self, buf: &mut [u8]) -> Result<usize, UnpackError> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            match self.state {
                State::Done => return Ok(0),
                State::NextFrame => {
                    if !self.start_frame()? {
                        self.state = State::Done;
                    }
                }
                State::InFrame => {
                    if self.decoder.can_collect() > 0 {
                        let n = self.decoder.read(buf)?;
                        if n > 0 {
                            self.frame_output += n as u64;
                            return Ok(n);
                        }
                    }
                    if self.decoder.is_finished() {
                        self.end_frame()?;
                        continue;
                    }
                    let strategy = BlockDecodingStrategy::UptoBytes(buf.len().max(1 << 17));
                    self.decoder
                        .decode_blocks(&mut self.source, strategy)
                        .map_err(map_error)?;
                }
            }
        }
    }
}

impl<R: Read> Read for ZstdDecoder<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_inner(buf).map_err(io::Error::from)
    }
}

/// A decoder error: "ends too early" when the input ended under it, the input's own error when
/// reading failed (a cancellation included), otherwise damaged data.
fn map_error(e: FrameDecoderError) -> UnpackError {
    if let FrameDecoderError::WindowSizeTooBig { requested, max } = e {
        return UnpackError::WindowTooLarge { requested, max };
    }
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&e);
    while let Some(c) = cause {
        if let Some(io) = c.downcast_ref::<io::Error>() {
            if let Some(UnpackError::Canceled) = io.get_ref().and_then(|i| i.downcast_ref::<UnpackError>()) {
                return UnpackError::Canceled;
            }
            if io.kind() == io::ErrorKind::UnexpectedEof {
                return UnpackError::ZstdTruncated;
            }
            return UnpackError::Io(io::Error::new(io.kind(), io.to_string()));
        }
        cause = c.source();
    }
    UnpackError::Zstd(e.to_string())
}
