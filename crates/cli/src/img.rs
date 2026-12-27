use crate::{args::Args, CliError};
use std::{
    fs::File,
    io::{Read, Write},
};

pub fn emit(args: &Args, out: &mut dyn Write) -> Result<(), CliError> {
    args.check_flags(&["width"])?;
    let [_, path] = args.positional.as_slice() else {
        return Err(CliError::usage("usage: putty-rs img PATH [--width N]"));
    };
    let width = if args.has("width") {
        Some(
            args.value("width")
                .and_then(|v| v.parse::<u16>().ok())
                .filter(|n| (1..=putty_vt::MAX_COLS).contains(n))
                .ok_or_else(|| CliError::usage("--width must be 1..1024 cells"))?,
        )
    } else {
        None
    };
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| {
            f.take(putty_image::MAX_FILE as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|e| CliError::error(format!("{path}: {e}")))?;
    // Validate before writing any escape bytes, including for redirected stdout.
    putty_image::decode(&bytes).map_err(CliError::error)?;
    let mut osc = Vec::with_capacity(bytes.len().div_ceil(3) * 4 + 64);
    putty_vt::encode_image(&bytes, width, &mut osc);
    out.write_all(&osc)
        .map_err(|e| CliError::error(e.to_string()))
}
