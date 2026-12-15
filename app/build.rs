use std::{fs, path::Path};

fn bundle(dir: &Path, out: &mut String) {
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    for file in files {
        if file.is_dir() {
            bundle(&file, out);
        } else if file.extension().is_some_and(|ext| ext == "toml") {
            let category = dir.file_name().unwrap().to_str().unwrap();
            if category != "generic" {
                let id = file.file_stem().unwrap().to_str().unwrap();
                out.push_str(&format!("[{category}.{id}]\n"));
            }
            out.push_str(&fs::read_to_string(file).unwrap());
            out.push('\n');
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=profiles");
    let mut profiles = String::new();
    bundle(Path::new("profiles"), &mut profiles);
    fs::write(
        Path::new(&std::env::var("OUT_DIR").unwrap()).join("profiles.toml"),
        profiles,
    )
    .unwrap();
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint UI failed to compile");
}
