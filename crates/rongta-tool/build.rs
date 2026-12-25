//! Embeds the manifest and the version information in wrongta-tool.exe.

#[path = "../../tools/windows_resources.rs"]
mod windows_resources;

fn main() {
    windows_resources::embed("wrongta-tool", "Wrongta Printer Tool (command line)");
}
