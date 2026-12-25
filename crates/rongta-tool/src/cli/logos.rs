//! Options of `logos`.

use clap::{Args, Subcommand};

use super::{DotOptions, ImageWidth, PaperArg, SendOptions};
use crate::target::Accepts;

#[derive(Subcommand)]
pub(crate) enum LogosAction {
    /// Print a stored logo and cut.
    Print {
        /// Number of the logo, 1 for the first one.
        #[arg(value_parser = clap::value_parser!(u8).range(1..=64))]
        slot: u8,
        #[command(flatten)]
        options: SendOptions,
    },
    /// List the saved copies of the logos that this program or wrongta-gui
    /// uploaded last. The printer itself cannot say what it has.
    Show,
    /// Save these copies as PNG files. `logos upload` can read them again.
    Export {
        /// Folder for the files. It has to be new or empty.
        folder: String,
    },
    /// Replace all logos in the printer with these pictures.
    ///
    /// The first file becomes logo 1. All logos that are in the printer now
    /// are lost, also those of other programs, and nothing can save them
    /// first. Rongta recommends at most 10 changes a day. Only over USB.
    Upload(UploadArgs),
    /// Delete all logos in the printer, also those of other programs. Only
    /// over USB.
    Clear {
        /// Do it without asking.
        #[arg(long)]
        yes: bool,
        #[command(flatten)]
        options: SendOptions,
    },
}

#[derive(Args)]
pub(crate) struct UploadArgs {
    /// PNG, JPEG or BMP files in the order of their numbers, at most 64.
    #[arg(value_name = "FILE", required = true)]
    pub(crate) images: Vec<String>,
    #[command(flatten)]
    pub(crate) dots: DotOptions,
    /// Width in dots, or as a share of the paper, e.g. 50%. Without it one dot
    /// for every pixel, scaled down if the paper is too narrow.
    #[arg(long, value_name = "DOTS|N%", value_parser = super::print::image_width)]
    pub(crate) width: Option<ImageWidth>,
    /// Width of the paper in millimetres.
    #[arg(long, value_name = "MM", value_enum, default_value_t = PaperArg::Mm80)]
    pub(crate) paper: PaperArg,
    /// Replace the logos without asking.
    #[arg(long)]
    pub(crate) yes: bool,
    #[command(flatten)]
    pub(crate) options: SendOptions,
}

impl LogosAction {
    pub(super) fn accepts(&self) -> Accepts {
        match self {
            LogosAction::Print { .. } => Accepts::DATA,
            // The copies belong to a printer on USB, and a change over the
            // network could not be checked.
            LogosAction::Show
            | LogosAction::Export { .. }
            | LogosAction::Upload(_)
            | LogosAction::Clear { .. } => Accepts::PRINTER,
        }
    }
}
