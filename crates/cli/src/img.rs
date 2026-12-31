#![expect(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    reason = "Encoded lengths are bounded by the image size limit."
)]

use crate::{args::Args, CliError};
use std::{
    fs::File,
    io::{Read, Write},
};

pub fn emit(args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    if args.has("help") {
        crate::help::print_topic(out, "img");
        return Ok(());
    }
    args.check_flags(&["width"])?;
    let [_, path] = args.positional.as_slice() else {
        return Err(CliError::usage("usage: turtle-tty img PATH [--width N]"));
    };
    let width = if args.has("width") {
        Some(
            args.value("width")
                .and_then(|v| v.parse::<u16>().ok())
                .filter(|n| (1..=turtle_tty_vt::MAX_COLS).contains(n))
                .ok_or_else(|| CliError::usage("--width must be 1..1024 cells"))?,
        )
    } else {
        None
    };
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| {
            f.take(turtle_tty_image::MAX_FILE as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|e| CliError::error(format!("{path}: {e}")))?;
    // Validate before writing any escape bytes, including for redirected stdout.
    turtle_tty_image::decode(&bytes).map_err(CliError::error)?;
    let mut osc = Vec::with_capacity(bytes.len().div_ceil(3) * 4 + 64);
    turtle_tty_vt::encode_image(&bytes, width, &mut osc);
    out.write_all(&osc)
        .map_err(|e| CliError::error(e.to_string()))
}
