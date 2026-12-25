//! Printer data as a picture or as readable text, for `render` and
//! `--preview`.

use rongta_escpos::render::{render, Options, Page};
use rongta_image::Raster;

use crate::error::Outcome;
use crate::output::warning;

/// Draw `data` without a word.
pub(crate) fn draw_quietly(data: &[u8], width_dots: u16) -> Result<Page, String> {
    let options = Options {
        width_dots,
        ..Options::default()
    };
    render(data, &options).map_err(|e| format!("cannot draw this: {e}"))
}

/// Draw `data` and mention what the drawing leaves out.
pub(crate) fn draw(data: &[u8], width_dots: u16) -> Outcome<Page> {
    let page = draw_quietly(data, width_dots)?;
    for note in page.notes() {
        warning!("{note}");
    }
    Ok(page)
}

/// The page as a PNG file.
pub(crate) fn png(page: &Page) -> Outcome<Vec<u8>> {
    let dots = page.bitmap();
    if dots.height() == 0 {
        return Err("there is no picture, because nothing would be printed".into());
    }
    // A page is at most 1024 dots wide.
    let width = u16::try_from(dots.stride()).map_err(|_| "the page is too wide")?;
    Ok(Raster::from_rows(width, dots.data().to_vec())?.to_png()?)
}
