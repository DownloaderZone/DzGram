// Copyright 2020 - developers of the `grammers` project.
//
// Licensed under the Apache License, Version 2.0 <LICENSE-APACHE or
// https://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or https://opensource.org/licenses/MIT>, at your
// option. This file may not be copied, modified, or distributed
// except according to those terms.

use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read};
use std::path::Path;

use grammers_tl_gen::{Config, Outputs, generate_rust_code};
use grammers_tl_parser::parse_tl_file;
use grammers_tl_parser::tl::Definition;

/// Load the type language definitions from a certain file.
/// Parse errors will be printed to `stderr`, and only the
/// valid results will be returned.
fn load_tl(file: &str) -> io::Result<Vec<Definition>> {
    let mut file = File::open(file)?;
    let mut contents = String::new();
    file.read_to_string(&mut contents)?;
    // Grammers groups constructors by module, while these layer 240
    // constructors only specify a namespace on the result. IDs stay explicit.
    contents = contents.replace(" ref:", " reference:");
    for (name, module) in [
        ("walletStakingPrepared", "wallet"),
        ("walletStakingInfo", "wallet"),
        ("agentProvider", "agent"),
        ("agentModel", "agent"),
        ("masks", "masks"),
        ("masksNotModified", "masks"),
    ] {
        contents = contents.replace(&format!("\n{name}#"), &format!("\n{module}.{name}#"));
    }
    Ok(parse_tl_file(&contents)
        .filter_map(|d| match d {
            Ok(d) => Some(d),
            Err(e) => {
                eprintln!("TL: parse error: {e:?}");
                None
            }
        })
        .collect())
}

/// Find the `// LAYER #` comment, and return its value if it's valid.
fn find_layer(file: &str) -> io::Result<Option<i32>> {
    const LAYER_MARK: &str = "LAYER";

    Ok(BufReader::new(File::open(file)?).lines().find_map(|line| {
        let line = line.unwrap();
        let trimmed = line.trim();
        trimmed
            .strip_prefix("//")
            .and_then(|s| s.split_once(LAYER_MARK))
            .and_then(|(_, s)| s.trim().parse().ok())
    }))
}

fn main() -> std::io::Result<()> {
    const API: &str = "../../compiler/api/source/main_api.tl";
    println!("cargo:rerun-if-changed={API}");
    println!("cargo:rerun-if-changed=tl/mtproto.tl");
    let layer = match find_layer(API)? {
        Some(x) => x,
        None => panic!("no layer information found in api.tl"),
    };

    let definitions = {
        let mut definitions = Vec::new();
        if cfg!(feature = "tl-api") {
            definitions.extend(load_tl(API)?);
        }
        if cfg!(feature = "tl-mtproto") {
            definitions.extend(load_tl("tl/mtproto.tl")?);
        }
        definitions
    };

    let output_dir = Path::new(&env::var("OUT_DIR").unwrap()).to_path_buf();
    let mut outputs = Outputs {
        common: BufWriter::new(File::create(output_dir.join("generated_common.rs"))?),
        types: BufWriter::new(File::create(output_dir.join("generated_types.rs"))?),
        functions: BufWriter::new(File::create(output_dir.join("generated_functions.rs"))?),
        enums: BufWriter::new(File::create(output_dir.join("generated_enums.rs"))?),
    };

    let config = Config {
        gen_name_for_id: true,
        deserializable_functions: cfg!(feature = "deserializable-functions"),
        impl_debug: cfg!(feature = "impl-debug"),
        impl_from_enum: cfg!(feature = "impl-from-enum"),
        impl_from_type: cfg!(feature = "impl-from-type"),
        impl_serde: cfg!(feature = "impl-serde"),
    };

    generate_rust_code(&mut outputs, &definitions, layer, &config)?;

    outputs.flush()?;

    Ok(())
}
