/// An 8-bit RGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

const fn hex(v: u32) -> Rgb8 {
    Rgb8 {
        r: (v >> 16) as u8,
        g: (v >> 8) as u8,
        b: v as u8,
    }
}

/// Colour palette used to resolve named and indexed terminal colours.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub ansi: [Rgb8; 16],
    pub foreground: Rgb8,
    pub background: Rgb8,
    pub cursor: Rgb8,
}

impl Palette {
    /// One Dark-like default palette.
    pub fn default_dark() -> Palette {
        Palette {
            ansi: [
                hex(0x282c34),
                hex(0xe06c75),
                hex(0x98c379),
                hex(0xe5c07b),
                hex(0x61afef),
                hex(0xc678dd),
                hex(0x56b6c2),
                hex(0xabb2bf),
                hex(0x5c6370),
                hex(0xe06c75),
                hex(0x98c379),
                hex(0xe5c07b),
                hex(0x61afef),
                hex(0xc678dd),
                hex(0x56b6c2),
                hex(0xffffff),
            ],
            foreground: hex(0xabb2bf),
            background: hex(0x282c34),
            cursor: hex(0x528bff),
        }
    }

    /// Resolve a 256-colour index: 0-15 ANSI, 16-231 cube, 232-255 grays.
    pub fn resolve_indexed(&self, index: u8) -> Rgb8 {
        const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
        match index {
            0..=15 => self.ansi[index as usize],
            16..=231 => {
                let i = (index - 16) as usize;
                Rgb8 {
                    r: LEVELS[i / 36],
                    g: LEVELS[(i / 6) % 6],
                    b: LEVELS[i % 6],
                }
            }
            232..=255 => {
                let v = 8 + 10 * (index - 232);
                Rgb8 { r: v, g: v, b: v }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cube_and_gray_ramp() {
        let p = Palette::default_dark();
        assert_eq!(p.resolve_indexed(16), Rgb8 { r: 0, g: 0, b: 0 });
        assert_eq!(
            p.resolve_indexed(231),
            Rgb8 {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(p.resolve_indexed(232), Rgb8 { r: 8, g: 8, b: 8 });
        assert_eq!(
            p.resolve_indexed(255),
            Rgb8 {
                r: 238,
                g: 238,
                b: 238
            }
        );
        assert_eq!(p.resolve_indexed(1), p.ansi[1]);
    }

    #[test]
    fn cube_channel_order_is_rgb() {
        let p = Palette::default_dark();
        assert_eq!(p.resolve_indexed(21), Rgb8 { r: 0, g: 0, b: 255 });
        assert_eq!(p.resolve_indexed(46), Rgb8 { r: 0, g: 255, b: 0 });
    }

    #[test]
    fn default_dark_constants() {
        let p = Palette::default_dark();
        assert_eq!(
            p.ansi[1],
            Rgb8 {
                r: 0xe0,
                g: 0x6c,
                b: 0x75
            }
        );
        assert_eq!(
            p.foreground,
            Rgb8 {
                r: 0xab,
                g: 0xb2,
                b: 0xbf
            }
        );
        assert_eq!(
            p.background,
            Rgb8 {
                r: 0x28,
                g: 0x2c,
                b: 0x34
            }
        );
        assert_eq!(
            p.cursor,
            Rgb8 {
                r: 0x52,
                g: 0x8b,
                b: 0xff
            }
        );
    }
}
