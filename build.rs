//! Embeds the translations, so a new file in `po/` needs no line of code.

use std::path::Path;
use std::{env, fs};

fn main() {
    println!("cargo::rerun-if-changed=po");
    let files = fs::read_dir("po").unwrap().map(|entry| entry.unwrap());
    let mut files: Vec<_> = files.map(|entry| entry.path()).collect();
    files.retain(|path| path.extension().is_some_and(|extension| extension == "po"));
    // A folder lists its files in another order on another machine.
    files.sort();
    let mut list = String::new();
    for path in files {
        let code = path.file_stem().unwrap();
        let text = fs::read_to_string(&path).unwrap();
        list += &format!("({code:?}, {text:?}),\n");
    }
    let out = env::var_os("OUT_DIR").unwrap();
    fs::write(Path::new(&out).join("po.rs"), format!("&[\n{list}]")).unwrap();
}
