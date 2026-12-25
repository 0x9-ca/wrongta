//! Embeds the manifest and the version information in wrongta-gui.exe.

#[path = "../../tools/windows_resources.rs"]
mod windows_resources;

fn main() {
    windows_resources::embed("wrongta-gui", "Wrongta Printer Tool");
}
