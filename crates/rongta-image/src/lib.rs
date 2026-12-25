//! Image files as dots for the printer, shared by the GUI and the CLI.
//!
//! * [`logo`] decodes image files and converts them for direct printing.
//! * [`stored_logos`] edits the list of logos for the printer's memory and
//!   keeps a copy of the last upload on this PC.

pub mod logo;
pub mod stored_logos;

#[cfg(test)]
mod test_dir;
