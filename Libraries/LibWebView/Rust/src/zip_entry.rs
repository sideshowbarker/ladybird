/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Inflating the deflated entries of an extension's zip archive.

use libcompress_rust::{Decompressor, Format};

use crate::rust_panic::abort_on_panic;

/// What inflating a zip entry's raw deflate data (RFC 1951) into a buffer of the size the entry declares gave.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InflateResult {
    /// The data inflated to exactly the buffer's size.
    Inflated,
    /// The data isn't raw deflate data.
    Damaged,
    /// The data inflated to fewer bytes than the buffer holds, or to more.
    WrongSize,
}

/// Inflates the data into the output, and no further: Inflating past its size is refused, rather than buffered.
pub fn inflate_zip_entry(mut input: &[u8], output: &mut [u8]) -> InflateResult {
    let mut decompressor = Decompressor::new(Format::Deflate);
    let mut filled = 0;
    while filled < output.len() && !decompressor.has_reached_end() {
        let Ok(step) = decompressor.decompress_into(input, &mut output[filled..]) else {
            return InflateResult::Damaged;
        };
        if step.consumed_input == 0 && step.output_length == 0 {
            break;
        }
        input = &input[step.consumed_input..];
        filled += step.output_length;
    }
    if filled < output.len() {
        return InflateResult::WrongSize;
    }
    if !decompressor.has_reached_end() {
        let mut extra = [0u8; 1];
        if let Ok(step) = decompressor.decompress_into(input, &mut extra)
            && step.output_length > 0
        {
            return InflateResult::WrongSize;
        }
    }
    InflateResult::Inflated
}

/// # Safety
/// `input` points to `input_length` bytes and `output` to `output_length` writable bytes, which don't overlap, or the
/// length is zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_inflate_zip_entry(
    input: *const u8,
    input_length: usize,
    output: *mut u8,
    output_length: usize,
) -> InflateResult {
    abort_on_panic(|| {
        // SAFETY: The caller says so.
        let (input, output) = unsafe {
            (
                ak::slice_from_raw_parts(input, input_length),
                ak::slice_from_raw_parts_mut(output, output_length),
            )
        };
        inflate_zip_entry(input, output)
    })
}

#[cfg(test)]
mod tests {
    use libcompress_rust::Compressor;

    use super::*;

    fn deflated(bytes: &[u8]) -> Vec<u8> {
        let mut compressor = Compressor::new(Format::Deflate);
        let mut data = compressor.compress(bytes).unwrap();
        data.extend(compressor.finish().unwrap());
        data
    }

    #[test]
    fn inflates_to_the_declared_size() {
        let text = b"background.js ".repeat(1000);
        let mut output = vec![0; text.len()];
        assert_eq!(
            inflate_zip_entry(&deflated(&text), &mut output),
            InflateResult::Inflated
        );
        assert_eq!(output, text);
    }

    #[test]
    fn refuses_data_that_inflates_past_the_declared_size() {
        let text = b"background.js ".repeat(1000);
        let mut output = vec![0; text.len() - 1];
        assert_eq!(
            inflate_zip_entry(&deflated(&text), &mut output),
            InflateResult::WrongSize
        );
    }

    #[test]
    fn refuses_data_that_inflates_short_of_the_declared_size() {
        let text = b"manifest.json".to_vec();
        let mut output = vec![0; text.len() + 1];
        assert_eq!(
            inflate_zip_entry(&deflated(&text), &mut output),
            InflateResult::WrongSize
        );
    }

    #[test]
    fn refuses_what_isnt_deflate_data() {
        let mut output = vec![0; 16];
        assert_eq!(inflate_zip_entry(&[0xff; 32], &mut output), InflateResult::Damaged);
    }
}
