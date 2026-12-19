//! Generate BuzzBee's original texture atlas, app icons, and launch images.

use std::env;
use std::ffi::{c_int, c_uint, c_ulong};
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::Path;

const SIZE: i32 = 256;
const FONT_Y: i32 = 200;
type Color = [u8; 4];

const OUTLINE: [u8; 4] = [58, 40, 22, 255];
const YELLOW: [u8; 4] = [255, 210, 63, 255];
const LIGHT: [u8; 4] = [255, 238, 150, 255];
const SHADE: [u8; 4] = [236, 150, 30, 255];
const STRIPE: [u8; 4] = [43, 38, 40, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];
const CHEEK: [u8; 4] = [250, 140, 120, 255];
const WING: [u8; 4] = [235, 248, 255, 215];
const WING_EDGE: [u8; 4] = [120, 170, 210, 255];
const HONEY: [u8; 4] = [247, 168, 35, 255];
const HONEY_EDGE: [u8; 4] = [196, 112, 16, 255];
const HONEY_LIGHT: [u8; 4] = [255, 204, 92, 255];
const WAX: [u8; 4] = [255, 226, 130, 255];
const WAX_SHADE: [u8; 4] = [232, 170, 60, 255];
const GRASS: [u8; 4] = [124, 206, 76, 255];
const GRASS_DARK: [u8; 4] = [78, 160, 46, 255];
const GRASS_EDGE: [u8; 4] = [46, 120, 30, 255];
const SOIL: [u8; 4] = [232, 200, 120, 255];
const SOIL_DARK: [u8; 4] = [214, 176, 96, 255];
const HILL: [u8; 4] = [152, 214, 120, 255];
const HILL_EDGE: [u8; 4] = [110, 180, 90, 255];
const SKY_TOP: [u8; 3] = [112, 200, 240];
const SKY_BOTTOM: [u8; 3] = [206, 238, 252];

// Atlas position and dimensions for each sprite, in C header order.
const REGIONS: [(&str, [i32; 4]); 12] = [
    ("WHITE", [0, 0, 4, 4]),
    ("BEE", [8, 0, 34, 26]),
    ("WING_UP", [44, 0, 20, 12]),
    ("WING_DOWN", [66, 0, 20, 12]),
    ("FLOWER_PINK", [88, 0, 7, 7]),
    ("FLOWER_WHITE", [96, 0, 7, 7]),
    ("PILLAR", [0, 32, 32, 32]),
    ("CAP", [32, 32, 60, 12]),
    ("CLOUD", [96, 32, 48, 22]),
    ("HILLS", [0, 80, 128, 40]),
    ("GRASS", [128, 80, 32, 16]),
    ("SOIL", [160, 80, 32, 32]),
];

const GLYPHS: &str = "0123456789ABCDEFGHIKLMNOPRSTUVWYZ!";
const FONT: [[u8; 7]; 34] = [
    [
        0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
    ],
    [
        0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
    ],
    [
        0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
    ],
    [
        0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
    ],
    [
        0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
    ],
    [
        0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
    ],
    [
        0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
    ],
    [
        0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110,
    ],
    [
        0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
    ],
    [
        0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
    ],
    [
        0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111,
    ],
    [
        0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
    ],
    [
        0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
    ],
    [
        0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
    ],
    [
        0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
    ],
    [
        0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
    ],
    [
        0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
    ],
    [
        0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
    ],
    [
        0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
    ],
    [
        0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
    ],
    [
        0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
    ],
    [
        0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
    ],
    [
        0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
    ],
    [
        0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010,
    ],
    [
        0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
    ],
    [
        0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
    ],
    [
        0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100,
    ],
];

const CLEAR: Color = [0; 4];
const NEIGHBORS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

struct Canvas {
    width: i32,
    height: i32,
    pixels: Vec<Color>,
}

impl Canvas {
    fn new(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            pixels: vec![CLEAR; (width * height) as usize],
        }
    }

    fn paint(width: i32, height: i32, mut color: impl FnMut(i32, i32) -> Color) -> Self {
        let mut canvas = Self::new(width, height);
        for y in 0..height {
            for x in 0..width {
                canvas.put(x, y, color(x, y));
            }
        }
        canvas
    }

    fn put(&mut self, x: i32, y: i32, color: Color) {
        if (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            self.pixels[(y * self.width + x) as usize] = color;
        }
    }

    fn plot(&mut self, points: &[(i32, i32)], color: Color) {
        for &(x, y) in points {
            self.put(x, y, color);
        }
    }

    fn get(&self, x: i32, y: i32) -> Color {
        self.pixels[(y * self.width + x) as usize]
    }

    fn paste(&mut self, other: &Self, left: i32, top: i32) {
        for y in 0..other.height {
            for x in 0..other.width {
                let color = other.get(x, y);
                if color[3] != 0 {
                    self.put(left + x, top + y, color);
                }
            }
        }
    }

    fn scaled(&self, factor: i32) -> Self {
        Self::paint(self.width * factor, self.height * factor, |x, y| {
            self.get(x / factor, y / factor)
        })
    }

    fn write_png(&self, path: &Path) -> io::Result<()> {
        let mut rows = Vec::with_capacity(((4 * self.width + 1) * self.height) as usize);
        for row in self.pixels.chunks(self.width as usize) {
            rows.push(0); // Unfiltered PNG scanline.
            rows.extend(row.as_flattened());
        }
        let mut header = Vec::with_capacity(13);
        header.extend(self.width.to_be_bytes());
        header.extend(self.height.to_be_bytes());
        header.extend([8, 6, 0, 0, 0]); // RGBA, eight bits per channel.
        let mut png = BufWriter::new(fs::File::create(path)?);
        png.write_all(b"\x89PNG\r\n\x1a\n")?;
        write_chunk(&mut png, b"IHDR", &header)?;
        write_chunk(&mut png, b"IDAT", &compress(&rows)?)?;
        write_chunk(&mut png, b"IEND", &[])?;
        png.flush()
    }
}

#[link(name = "z")]
unsafe extern "C" {
    fn compressBound(length: c_ulong) -> c_ulong;
    fn compress2(
        output: *mut u8,
        output_length: *mut c_ulong,
        input: *const u8,
        input_length: c_ulong,
        level: c_int,
    ) -> c_int;
    fn crc32(initial: c_ulong, input: *const u8, length: c_uint) -> c_ulong;
}

fn compress(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let length = bytes.len() as c_ulong;
    // zlib supplies the buffer size required to compress this input.
    let mut output_length = unsafe { compressBound(length) };
    let mut output = vec![0; output_length as usize];
    let status = unsafe {
        compress2(
            output.as_mut_ptr(),
            &mut output_length,
            bytes.as_ptr(),
            length,
            9,
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!(
            "zlib compression failed with status {status}"
        )));
    }
    output.truncate(output_length as usize);
    Ok(output)
}

fn write_chunk(png: &mut impl Write, kind: &[u8; 4], bytes: &[u8]) -> io::Result<()> {
    let length = bytes.len() as u32;
    png.write_all(&length.to_be_bytes())?;
    png.write_all(kind)?;
    png.write_all(bytes)?;
    // PNG's CRC is over the chunk type followed by the chunk data.
    let crc = unsafe { crc32(crc32(0, kind.as_ptr(), 4), bytes.as_ptr(), length) } as u32;
    png.write_all(&crc.to_be_bytes())
}

fn ellipse(cx: f64, cy: f64, rx: f64, ry: f64) -> impl Fn(i32, i32) -> bool {
    move |x, y| {
        ((f64::from(x) + 0.5 - cx) / rx).powi(2) + ((f64::from(y) + 0.5 - cy) / ry).powi(2) <= 1.0
    }
}

fn edge(inside: &impl Fn(i32, i32) -> bool, x: i32, y: i32) -> bool {
    NEIGHBORS.iter().any(|(dx, dy)| !inside(x + dx, y + dy))
}

fn bee() -> Canvas {
    let inside = ellipse(17.0, 15.0, 13.5, 9.5);
    let mut canvas = Canvas::paint(34, 26, |x, y| {
        if !inside(x, y) {
            CLEAR
        } else if edge(&inside, x, y) {
            OUTLINE
        } else if matches!(x, 11..=13 | 18..=20) {
            STRIPE
        } else if y < 10 {
            LIGHT
        } else if y > 20 {
            SHADE
        } else {
            YELLOW
        }
    });
    canvas.plot(&[(8, 9), (9, 9), (8, 10)], WHITE); // Shine.
    for x in 25..29 {
        for y in 10..14 {
            canvas.put(x, y, WHITE);
        }
    }
    canvas.plot(&[(27, 11), (28, 11), (27, 12), (28, 12), (25, 10)], OUTLINE);
    canvas.plot(&[(28, 17), (29, 17)], CHEEK);
    canvas.plot(&[(1, 15), (2, 15), (3, 15), (2, 16), (3, 16)], OUTLINE);
    canvas.plot(&[(24, 6), (25, 5), (26, 4), (27, 3), (28, 2)], OUTLINE);
    canvas.plot(&[(28, 1), (29, 1), (28, 2), (29, 2)], STRIPE);
    canvas
}

fn wing(radius: f64) -> Canvas {
    let inside = ellipse(10.0, 6.0, 9.5, radius);
    let mut canvas = Canvas::paint(20, 12, |x, y| {
        if !inside(x, y) {
            CLEAR
        } else if edge(&inside, x, y) {
            WING_EDGE
        } else {
            WING
        }
    });
    for (x, y) in [(6, 4), (7, 4), (8, 4), (6, 5)] {
        if inside(x, y) {
            canvas.put(x, y, WHITE);
        }
    }
    canvas
}

fn flower(petal: Color) -> Canvas {
    let mut canvas = Canvas::new(7, 7);
    canvas.plot(
        &[
            (3, 1),
            (2, 2),
            (4, 2),
            (1, 3),
            (5, 3),
            (2, 4),
            (4, 4),
            (3, 5),
        ],
        petal,
    );
    canvas.put(3, 3, YELLOW);
    canvas.put(3, 6, GRASS_EDGE);
    canvas
}

fn honeycomb() -> Canvas {
    // Include cells outside the tile so the shape repeats at its edges.
    let centers: Vec<_> = (-1i32..6)
        .flat_map(|row| {
            (-1..3).map(move |column| (16 * column + row.rem_euclid(2) * 8 + 4, 8 * row + 4))
        })
        .collect();
    let mut distances = Vec::with_capacity(centers.len());
    Canvas::paint(32, 32, |x, y| {
        let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
        distances.clear();
        distances.extend(centers.iter().map(|&(cx, cy)| {
            let distance = (x - f64::from(cx)).powi(2) * 0.6 + (y - f64::from(cy)).powi(2);
            (distance, cx, cy)
        }));
        distances.sort_unstable_by(|left, right| {
            left.0
                .total_cmp(&right.0)
                .then_with(|| (left.1, left.2).cmp(&(right.1, right.2)))
        });
        let (nearest, cx, cy) = distances[0];
        if distances[1].0.sqrt() - nearest.sqrt() < 1.1 {
            HONEY_EDGE
        } else if x - f64::from(cx) < -1.5 && y - f64::from(cy) < -0.5 {
            HONEY_LIGHT
        } else {
            HONEY
        }
    })
}

fn cap() -> Canvas {
    Canvas::paint(60, 12, |x, y| {
        if matches!(x, 0 | 59) && matches!(y, 0 | 11) {
            CLEAR
        } else if matches!(x, 0 | 59) || matches!(y, 0 | 11) {
            OUTLINE
        } else if y == 1 && (4..=40).contains(&x) {
            WHITE
        } else if y >= 8 {
            WAX_SHADE
        } else {
            WAX
        }
    })
}

fn cloud() -> Canvas {
    let blobs = [
        (12.0, 13.0, 8.5f64),
        (24.0, 9.0, 9.0),
        (36.0, 13.0, 8.5),
        (24.0, 15.0, 8.0),
    ];
    Canvas::paint(48, 22, |x, y| {
        if !blobs.iter().any(|&(cx, cy, radius)| {
            (f64::from(x) + 0.5 - cx).powi(2) + (f64::from(y) + 0.5 - cy).powi(2) <= radius * radius
        }) {
            CLEAR
        } else if y < 15 {
            [255, 255, 255, 235]
        } else {
            [226, 241, 251, 235]
        }
    })
}

fn hills() -> Canvas {
    use std::f64::consts::PI;
    let mut canvas = Canvas::new(128, 40);
    for x in 0..128 {
        let position = f64::from(x);
        let height = 22.0
            + 8.0 * (2.0 * PI * position / 128.0).sin()
            + 5.0 * (4.0 * PI * position / 128.0 + 1.0).sin();
        let top = (40.0 - height).round_ties_even() as i32;
        for y in top..40 {
            let highlight = y == top || y > top + 3 && (x * 7 + y * 3) % 23 == 0;
            canvas.put(x, y, if highlight { HILL_EDGE } else { HILL });
        }
    }
    canvas
}

fn grass() -> Canvas {
    Canvas::paint(32, 16, |x, y| {
        let top = if matches!(x % 8, 2..=4) { 1 } else { 2 };
        if y < top {
            CLEAR
        } else if y == top {
            GRASS_EDGE
        } else if y >= 14 {
            SOIL_DARK
        } else if y == 13 || (matches!((x + y) % 8, 0 | 1) && y < 11) {
            GRASS_DARK
        } else {
            GRASS
        }
    })
}

fn soil() -> Canvas {
    Canvas::paint(32, 32, |x, y| {
        let speck = (x * 13 + y * 7) % 29 == 0 || (x * 5 + y * 11) % 31 == 0;
        if speck {
            SOIL_DARK
        } else {
            SOIL
        }
    })
}

fn atlas() -> Canvas {
    let sprites = [
        Canvas::paint(4, 4, |_, _| WHITE),
        bee(),
        wing(5.5),
        wing(3.2),
        flower([255, 150, 190, 255]),
        flower(WHITE),
        honeycomb(),
        cap(),
        cloud(),
        hills(),
        grass(),
        soil(),
    ];
    let mut canvas = Canvas::new(SIZE, SIZE);
    for ((name, [x, y, width, height]), sprite) in REGIONS.iter().zip(&sprites) {
        assert_eq!((sprite.width, sprite.height), (*width, *height), "{name}");
        canvas.paste(sprite, *x, *y);
    }
    for (index, glyph) in FONT.iter().enumerate() {
        for (row, &bits) in glyph.iter().enumerate() {
            for column in 0..5 {
                if bits & (1 << (4 - column)) != 0 {
                    canvas.put(index as i32 * 6 + column, FONT_Y + row as i32, WHITE);
                }
            }
        }
    }
    canvas
}

fn write_header(canvas: &Canvas, path: &Path) -> io::Result<()> {
    let mut header = BufWriter::new(fs::File::create(path)?);
    writeln!(
        header,
        "// Generated by art.rs: BuzzBee's texture atlas. Do not edit."
    )?;
    writeln!(header, "#define ATLAS_SIZE {SIZE}")?;
    writeln!(header, "#define FONT_Y {FONT_Y}")?;
    writeln!(header, "static const char GLYPHS[] = \"{GLYPHS}\";")?;
    for (name, [x, y, width, height]) in REGIONS {
        writeln!(
            header,
            "#define R_{name} ((Region){{{x}, {y}, {width}, {height}}})"
        )?;
    }
    let bytes = canvas.pixels.as_flattened();
    writeln!(
        header,
        "static const unsigned char atlas_pixels[{}] = {{",
        bytes.len()
    )?;
    for row in bytes.as_chunks::<32>().0 {
        for byte in row {
            write!(header, "{byte},")?;
        }
        writeln!(header)?;
    }
    writeln!(header, "}};")?;
    header.flush()
}

fn scene(width: i32, height: i32) -> Canvas {
    let ground = height * 404 / 480;
    let mut canvas = Canvas::paint(width, height, |_, y| {
        let mix = (f64::from(y) / f64::from(ground)).min(1.0);
        let mut color = WHITE;
        for (index, (&top, &bottom)) in SKY_TOP.iter().zip(&SKY_BOTTOM).enumerate() {
            let top = f64::from(top);
            color[index] = (top + (f64::from(bottom) - top) * mix) as u8;
        }
        color
    });
    let hill = hills();
    for left in (0..width).step_by(hill.width as usize) {
        canvas.paste(&hill, left, ground - hill.height + 4);
    }
    let (blade, earth) = (grass(), soil());
    for left in (0..width).step_by(32) {
        canvas.paste(&blade, left, ground);
        for top in (ground + 16..height).step_by(32) {
            canvas.paste(&earth, left, top);
        }
    }
    canvas
}

fn icons(bundle: &Path) -> io::Result<()> {
    let (comb, bee, wing) = (honeycomb(), bee(), wing(5.5));
    let background = |size| Canvas::paint(size, size, |x, y| comb.get(x % 32, y % 32));
    let mut small = background(57);
    small.paste(&bee, 11, 18);
    small.paste(&wing, 15, 14);
    small.write_png(&bundle.join("Icon.png"))?;

    let mut large = background(114);
    large.paste(&bee.scaled(3), 6, 34);
    large.paste(&wing.scaled(3), 18, 22);
    large.write_png(&bundle.join("Icon@2x.png"))
}

fn main() -> io::Result<()> {
    let args = env::args_os().skip(1).collect::<Vec<_>>();
    let [output, bundle] = args.as_slice() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: buzzbee-art OUTPUT_DIRECTORY BUNDLE_DIRECTORY",
        ));
    };
    let (output, bundle) = (Path::new(output), Path::new(bundle));
    fs::create_dir_all(output)?;
    fs::create_dir_all(bundle)?;
    write_header(&atlas(), &output.join("atlas.h"))?;
    icons(bundle)?;
    let meadow = scene(320, 480);
    meadow.write_png(&bundle.join("Default.png"))?;
    meadow.scaled(2).write_png(&bundle.join("Default@2x.png"))
}
