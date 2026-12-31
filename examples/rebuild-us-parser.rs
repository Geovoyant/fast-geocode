use fast_geocode::{
    builder::training::{TYPED_QUERIES_SECTION, retrain_us_osm},
    container::{Container, Writer},
};
use std::{env, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let [source, assets, scratch, report_path, output]: [PathBuf; 5] = env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| "expected US.ogp ASSETS SCRATCH REPORT.json NEW.ogp")?;
    if output.try_exists()? || report_path.try_exists()? || scratch.try_exists()? {
        return Err("use fresh scratch, report and output paths".into());
    }
    let (weights, report) = retrain_us_osm(&source, &assets, &scratch)?;
    let credits = report.typed_queries.to_bytes();
    fs::write(report_path, serde_json::to_vec_pretty(&report)?)?;
    let original = Container::open(&source)?;
    let mut sections = original.sections().iter().collect::<Vec<_>>();
    sections.sort_by_key(|(_, info)| info.offset);
    let mut writer = Writer::create(&output)?;
    for (name, info) in sections {
        match name.as_str() {
            "parse/weights" => writer.add(name, info.version, &weights)?,
            TYPED_QUERIES_SECTION => writer.add(name, info.version, &credits)?,
            _ => writer.add(name, info.version, &original.raw_section(name)?)?,
        }
    }
    writer.finish()?;
    let rebuilt = Container::open(&output)?;
    rebuilt.verify()?;
    if &rebuilt.raw_section("parse/weights")?[..] != weights.as_slice()
        || &rebuilt.raw_section(TYPED_QUERIES_SECTION)?[..] != credits.as_slice()
    {
        return Err("parser section mismatch".into());
    }
    println!("Verified US pack {:016x}", rebuilt.fingerprint());
    Ok(())
}
