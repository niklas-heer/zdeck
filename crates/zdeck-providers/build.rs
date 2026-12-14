//! Compile only the bundled completers, with the same Morrow version and
//! interface as the runtime. No external Morrow installation or cache needed.
use std::{env, error::Error, fs, path::PathBuf};

use morrow::{CompileLimits, SourceSet};

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=zdeck.mr");
    println!("cargo::rerun-if-changed=plugins");
    let out = PathBuf::from(env::var("OUT_DIR")?);
    let interface = fs::read_to_string("zdeck.mr")?;
    for entry in fs::read_dir("plugins")? {
        let path = entry?.path();
        if path.extension().is_none_or(|ext| ext != "mr") {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("invalid plugin name")?;
        let name = format!("builtin_{stem}");
        let mut sources = SourceSet::new();
        sources.add("zdeck", &interface)?;
        sources.add(&name, fs::read_to_string(&path)?)?;
        let program = morrow::compile(&sources, &name, &CompileLimits::default())
            .map_err(|err| format!("{}: {err}", path.display()))?;
        fs::write(out.join(format!("{stem}.mrb")), morrow::encode(&program))?;
    }
    Ok(())
}
