//! ESC/POS command builder and status parser.
//!
//! This replaces the command-generation parts of the original `PrinterTool`
//! dialogs ("80Cmd Test", "Set Printer", ...) with a small, testable library.

mod bitmap;
pub mod codepage;
mod commands;
pub mod decode;
mod font;
#[cfg(test)]
mod fuzz;
pub mod guard;
pub mod qr;
pub mod qr_content;
pub mod receipt;
pub mod render;
pub mod rp332;
pub mod sheets;
mod status;
pub mod symbols;

pub use bitmap::Bitmap;
pub use commands::{
    barcode_width, code128_auto, largest_barcode_width, largest_qr_module, qr_width, Align,
    BarcodeKind, BarcodeText, BarcodeTextFont, BarcodeTextPosition, CutMode, DrawerPin, EscPos,
    EscPosError, Pdf417, QrErrorCorrection, SymbolWidth, BARCODE_MAX_WIDTH, BARCODE_MIN_WIDTH,
    COLUMN_BITMAP_MAX_DOTS, QR_MAX_DATA, QR_MAX_MODULE, RASTER_BAND_ROWS, RASTER_MAX_ROWS,
    RASTER_MAX_WIDTH_BYTES,
};
pub use rp332::{nv_logo_define, NvLogo};
pub use status::{
    is_status_byte, ErrorStatus, OfflineStatus, PaperStatus, PrinterStatus, StatusReport,
};

/// ESC (0x1B), the escape introducer.
pub const ESC: u8 = 0x1B;
/// GS (0x1D), the group separator introducer.
pub const GS: u8 = 0x1D;
/// DLE (0x10), the data link escape introducer.
pub const DLE: u8 = 0x10;
/// FS (0x1C), the file separator introducer.
pub const FS: u8 = 0x1C;
