//! Build the vendored rcheevos client and its disc hasher for Cargo's target.

use std::path::Path;

pub fn build(root: &Path) {
    // C assertions embed the source path. Keep the build machine's
    // username and checkout location out of the distributed executable.
    let vendor = Path::new("../../vendor/rcheevos-12.5.0");
    let include = vendor.join("include");
    let src = vendor.join("src");
    let bridges = Path::new("src/ra");
    // The release sound is a private 160 ms, 44.1 kHz mono PCM asset.
    // Local source builds without it retain silent notifications.
    println!("cargo:rustc-check-cfg=cfg(pe2_ra_bubble)");
    let sound = root.join("local/ra-bubble.s16le");
    if sound.is_file() {
        println!("cargo:rerun-if-changed={}", sound.display());
        println!("cargo:rustc-cfg=pe2_ra_bubble");
    }

    for dir in [&include, &src, bridges] {
        println!("cargo:rerun-if-changed={}", dir.display());
    }

    // Keep the client, runtime, API and disc reader on the same feature flags.
    // No libretro, external client, RAIntegration, or non-disc hash backends.
    let mut build = cc::Build::new();
    build
        .include(&include)
        .include(&src)
        .define("RC_STATIC", None)
        .define("RC_CLIENT_SUPPORTS_HASH", None)
        .define("RC_HASH_NO_ROM", None)
        .define("RC_HASH_NO_ZIP", None)
        .define("RC_HASH_NO_ENCRYPTED", None)
        .define("_CRT_SECURE_NO_WARNINGS", None)
        .files(SOURCES.iter().map(|file| src.join(file)))
        .file(bridges.join("hash_bridge.c"))
        .file(bridges.join("bridge.c"));
    build.compile("pe2_rcheevos");
}

const SOURCES: &[&str] = &[
    "rc_client.c",
    "rc_compat.c",
    "rc_util.c",
    "rc_version.c",
    "rapi/rc_api_common.c",
    "rapi/rc_api_info.c",
    "rapi/rc_api_runtime.c",
    "rapi/rc_api_user.c",
    "rcheevos/alloc.c",
    "rcheevos/condition.c",
    "rcheevos/condset.c",
    "rcheevos/consoleinfo.c",
    "rcheevos/format.c",
    "rcheevos/lboard.c",
    "rcheevos/memref.c",
    "rcheevos/operand.c",
    "rcheevos/rc_validate.c",
    "rcheevos/richpresence.c",
    "rcheevos/runtime.c",
    "rcheevos/runtime_progress.c",
    "rcheevos/trigger.c",
    "rcheevos/value.c",
    "rhash/cdreader.c",
    "rhash/hash.c",
    "rhash/hash_disc.c",
    "rhash/md5.c",
];
