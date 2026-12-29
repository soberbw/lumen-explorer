use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter};

use lzma_rust2::{LzmaOptions, LzmaWriter};

fn main() -> io::Result<()> {
    let mut args = env::args().skip(1);
    let src = args.next().expect("usage: pack_lzma <input> <output>");
    let dst = args.next().expect("usage: pack_lzma <input> <output>");

    let input_file = File::open(&src)?;
    let input_len = input_file.metadata()?.len();
    let mut reader = BufReader::new(input_file);
    let writer_file = BufWriter::new(File::create(&dst)?);
    let opts = LzmaOptions::with_preset(9);
    let mut lzma = LzmaWriter::new_use_header(writer_file, &opts, Some(input_len))?;
    io::copy(&mut reader, &mut lzma)?;
    lzma.finish()?;
    Ok(())
}
