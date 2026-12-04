extern crate bindgen;
extern crate cc;
extern crate walkdir;

use std::env;
use std::path::PathBuf;
use walkdir::WalkDir;

const CPAL_ASIO_DIR: &str = "CPAL_ASIO_DIR";

const ASIO_HEADER: &str = "common/asio.h";
const ASIO_SYS_HEADER: &str = "common/asiosys.h";
const ASIO_DRIVERS_HEADER: &str = "host/asiodrivers.h";

fn checked_sdk_dir() -> PathBuf {
    println!("cargo:rerun-if-env-changed={}", CPAL_ASIO_DIR);
    let directory = env::var_os(CPAL_ASIO_DIR)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .expect("ASIO SDK gate: CPAL_ASIO_DIR must point to an existing absolute directory");
    for header in &[ASIO_HEADER, ASIO_SYS_HEADER, ASIO_DRIVERS_HEADER] {
        let path = directory.join(header);
        assert!(path.is_file(), "ASIO SDK gate: missing {}", header);
        println!("cargo:rerun-if-changed={}", path.display());
    }
    directory
}

fn main() {
    let cpal_asio_dir = checked_sdk_dir();
    println!("cargo:rerun-if-changed=asio-link");
    create_lib(&cpal_asio_dir);
    create_bindings(&cpal_asio_dir);
    println!("cargo:rustc-link-lib=dylib=ole32");
    println!("cargo:rustc-link-lib=dylib=User32");
    println!("cargo:rustc-check-cfg=cfg(asio)");
    println!("cargo:rustc-cfg=asio");
}
fn create_lib(cpal_asio_dir: &PathBuf) {
    let mut cpp_paths: Vec<PathBuf> = Vec::new();
    let mut host_dir = cpal_asio_dir.clone();
    let mut pc_dir = cpal_asio_dir.clone();
    let mut common_dir = cpal_asio_dir.clone();
    host_dir.push("host");
    common_dir.push("common");
    pc_dir.push("host/pc");

    // Gathers cpp files from directories
    let walk_a_dir = |dir_to_walk, paths: &mut Vec<PathBuf>| {
        for entry in WalkDir::new(&dir_to_walk).max_depth(1) {
            let entry = match entry {
                Err(e) => {
                    println!("error: {}", e);
                    continue;
                }
                Ok(entry) => entry,
            };
            match entry.path().extension().and_then(|s| s.to_str()) {
                None => continue,
                Some("cpp") => {
                    // Skip macos bindings
                    if entry.path().file_name().unwrap().to_str() == Some("asiodrvr.cpp") {
                        continue;
                    }
                    paths.push(entry.path().to_path_buf())
                }
                Some(_) => continue,
            };
        }
    };

    // Get all cpp files for building SDK library
    walk_a_dir(host_dir, &mut cpp_paths);
    walk_a_dir(pc_dir, &mut cpp_paths);
    walk_a_dir(common_dir, &mut cpp_paths);

    // build the asio lib
    cc::Build::new()
        .include(format!("{}/{}", cpal_asio_dir.display(), "host"))
        .include(format!("{}/{}", cpal_asio_dir.display(), "common"))
        .include(format!("{}/{}", cpal_asio_dir.display(), "host/pc"))
        .include("asio-link/helpers.hpp")
        .file("asio-link/helpers.cpp")
        .files(cpp_paths)
        .cpp(true)
        .compile("libasio.a");
}

fn create_bindings(cpal_asio_dir: &PathBuf) {
    let asio_header = cpal_asio_dir.join(ASIO_HEADER);
    let asio_sys_header = cpal_asio_dir.join(ASIO_SYS_HEADER);
    let asio_drivers_header = cpal_asio_dir.join(ASIO_DRIVERS_HEADER);
    // The bindgen::Builder is the main entry point
    // to bindgen, and lets you build up options for
    // the resulting bindings.
    let bindings = bindgen::Builder::default()
        // The input header we would like to generate
        // bindings for.
        .header(
            asio_header
                .to_str()
                .expect("ASIO SDK header path is not UTF-8"),
        )
        .header(
            asio_sys_header
                .to_str()
                .expect("ASIO SDK header path is not UTF-8"),
        )
        .header(
            asio_drivers_header
                .to_str()
                .expect("ASIO SDK header path is not UTF-8"),
        )
        .header("asio-link/helpers.hpp")
        .clang_arg("-x")
        .clang_arg("c++")
        .clang_arg("-std=c++14")
        .clang_arg(format!("-I{}/{}", cpal_asio_dir.display(), "host/pc"))
        .clang_arg(format!("-I{}/{}", cpal_asio_dir.display(), "host"))
        .clang_arg(format!("-I{}/{}", cpal_asio_dir.display(), "common"))
        // Need to whitelist to avoid binding tp c++ std::*
        .allowlist_type("AsioDrivers")
        .allowlist_type("AsioDriver")
        .allowlist_type("ASIOTime")
        .allowlist_type("ASIOTimeInfo")
        .allowlist_type("ASIODriverInfo")
        .allowlist_type("ASIOBufferInfo")
        .allowlist_type("ASIOCallbacks")
        .allowlist_type("ASIOSamples")
        .allowlist_type("ASIOSampleType")
        .allowlist_type("ASIOSampleRate")
        .allowlist_type("ASIOChannelInfo")
        .allowlist_type("AsioTimeInfoFlags")
        .allowlist_type("ASIOTimeCodeFlags")
        .allowlist_var("kAsioSelectorSupported")
        .allowlist_var("kAsioEngineVersion")
        .allowlist_var("kAsioResetRequest")
        .allowlist_var("kAsioBufferSizeChange")
        .allowlist_var("kAsioResyncRequest")
        .allowlist_var("kAsioLatenciesChanged")
        .allowlist_var("kAsioSupportsTimeInfo")
        .allowlist_var("kAsioSupportsTimeCode")
        .allowlist_var("kAsioMMCCommand")
        .allowlist_var("kAsioSupportsInputMonitor")
        .allowlist_var("kAsioSupportsInputGain")
        .allowlist_var("kAsioSupportsInputMeter")
        .allowlist_var("kAsioSupportsOutputGain")
        .allowlist_var("kAsioSupportsOutputMeter")
        .allowlist_var("kAsioOverload")
        .allowlist_function("ASIOGetChannels")
        .allowlist_function("ASIOGetChannelInfo")
        .allowlist_function("ASIOGetBufferSize")
        .allowlist_function("ASIOGetSamplePosition")
        .allowlist_function("get_sample_rate")
        .allowlist_function("set_sample_rate")
        .allowlist_function("can_sample_rate")
        .allowlist_function("ASIOInit")
        .allowlist_function("ASIOCreateBuffers")
        .allowlist_function("ASIOStart")
        .allowlist_function("ASIOStop")
        .allowlist_function("ASIODisposeBuffers")
        .allowlist_function("ASIOExit")
        .allowlist_function("load_asio_driver")
        .allowlist_function("remove_current_driver")
        .allowlist_function("get_driver_names")
        .bitfield_enum("AsioTimeInfoFlags")
        .bitfield_enum("ASIOTimeCodeFlags")
        // Finish the builder and generate the bindings.
        .generate()
        // Unwrap the Result and panic on failure.
        .expect("Unable to generate bindings");

    // Write the bindings to the $OUT_DIR/bindings.rs file.
    let out_path = PathBuf::from(env::var("OUT_DIR").expect("bad path"));

    bindings
        .write_to_file(out_path.join("asio_bindings.rs"))
        .expect("Couldn't write bindings!");
}
