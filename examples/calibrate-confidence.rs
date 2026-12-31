use std::{
    fs::File,
    io::{self, BufReader, BufWriter},
    path::PathBuf,
};

use clap::Parser;
use fast_geocode::calibration::independent;

#[derive(Parser)]
struct Args {
    #[arg(long)]
    pack: PathBuf,
    #[arg(long)]
    references: PathBuf,
}

fn main() -> fast_geocode::Result<()> {
    let args = Args::parse();
    independent::run(
        &args.pack,
        BufReader::new(File::open(args.references)?),
        BufWriter::new(io::stdout().lock()),
    )
}
