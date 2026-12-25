//! The splash logo: the Arch Linux mark in half blocks, which the window draws to the pixel.

/// The steps, smallest first. That one is drawn by hand, as a raster loses its feet at this size,
/// the larger ones are rastered from the mark.
const STEPS: [&[&str]; 3] = [
    &[
        "          ▄█▄          ",
        "         ▄███▄         ",
        "        ▄█████▄        ",
        "       ▄███████▄       ",
        "      ███████████      ",
        "    ▄█████▀ ▀█████▄    ",
        "   ▄█████▀   ▀█████▄   ",
        "  ████▀▀▀     ▀▀▀████  ",
        "▄█▀▀▀             ▀▀▀█▄",
    ],
    &[
        "                ▄                ",
        "               ███               ",
        "              █████              ",
        "             ███████▄            ",
        "           ▄▄▄███████▄           ",
        "          ▄███████████▄          ",
        "         ███████████████         ",
        "       ▄███████▀▀▀███████▄       ",
        "      ▄██████▀     ▀██████▄      ",
        "    ▄████████       ████████     ",
        "   ▄█████████       ████████▄▄   ",
        "  ████▀▀▀               ▀▀▀███▄  ",
        " ▀▀                           ▀▀ ",
    ],
    &[
        "                       ▄                       ",
        "                      ███                      ",
        "                    ▄█████                     ",
        "                   ▄███████                    ",
        "                  ▄█████████▄                  ",
        "                  ▀██████████▄                 ",
        "                ███▄▄█████████▄                ",
        "               █████████████████               ",
        "             ▄███████████████████▄             ",
        "            ▄█████████████████████▄            ",
        "           ██████████▀▀▀▀███████████           ",
        "         ▄█████████▀       ██████████▄         ",
        "        ██████████▀         ██████████▄        ",
        "      ▄███████████           █████████▀▀       ",
        "     ▄████████████          ▄██████████▄▄      ",
        "    ████████▀▀▀                ▀▀▀▀███████▄    ",
        "  ▄███▀▀▀                             ▀▀▀███▄  ",
        " ▀▀▀                                       ▀▀▄ ",
    ],
];

/// The largest step that takes at most a third of `height` and fits `width`, else the smallest.
pub fn step(width: u16, height: u16) -> &'static [&'static str] {
    let fits = |step: &&&[&str]| {
        step.len() * 3 <= height as usize && step[0].chars().count() <= width as usize
    };
    STEPS.iter().rev().find(fits).unwrap_or(&STEPS[0])
}
