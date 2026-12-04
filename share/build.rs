//! Turns the protocol's .proto files into Rust, without needing protoc.

const FILES: &[&str] = &[
    "device_to_device_messages.proto",
    "offline_wire_formats.proto",
    "securegcm.proto",
    "securemessage.proto",
    "sharing_enums.proto",
    "ukey.proto",
    "wire_format.proto",
];

fn main() {
    println!("cargo:rerun-if-changed=proto");
    let descriptors = protox::compile(FILES, ["proto"]).expect("the .proto files should be valid");
    prost_build::Config::new()
        .compile_fds(descriptors)
        .expect("the .proto files should turn into Rust");
}
