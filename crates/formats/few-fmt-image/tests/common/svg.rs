//! SVG pictures whose drawing holds far more than the drawing itself.

/// A drop shadow under a 100 by 100 square, the shadow's region three
/// times as large each way: drawn, its layer and the filter's images each
/// hold more than twice the drawing.
pub const SHADOWED: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
                            width=\"200\" \
    height=\"200\"><filter id=\"s\" x=\"-100%\" y=\"-100%\" \
                            width=\"300%\" height=\"300%\">\
    <feGaussianBlur in=\"SourceAlpha\" stdDeviation=\"6\"/><feOffset \
                            dx=\"6\" dy=\"6\"/>\
    <feMerge><feMergeNode/><feMergeNode \
                            in=\"SourceGraphic\"/></feMerge></filter>\
    <rect x=\"40\" y=\"40\" width=\"100\" height=\"100\" fill=\"#0f0\" \
                            filter=\"url(#s)\"/></svg>";

/// Two filtered groups, one in the other, around a square far larger than
/// the picture, their filters' region as large as it: each group a layer
/// as large as resvg lets a filter's be, five times the drawing each way,
/// so drawn it holds over fifty times the drawing.
pub const NESTED_WIDE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
                               width=\"200\" \
    height=\"200\"><filter id=\"f\" filterUnits=\"userSpaceOnUse\" \
                               x=\"-5000\" \
    y=\"-5000\" width=\"10000\" height=\"10000\"><feOffset dx=\"1\"/>\
                               </filter>\
    <g filter=\"url(#f)\"><g filter=\"url(#f)\"><rect x=\"-5000\" \
                               y=\"-5000\" \
    width=\"10000\" height=\"10000\"/></g></g></svg>";

/// A filtered group turned an eighth of a turn around a square far larger
/// than the picture, its filter's region as large as it: resvg filters it
/// unturned, on a layer as large as its bound turned back, which takes
/// twice the area the bound does.
pub const TURNED_WIDE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
                               width=\"200\" \
    height=\"200\"><filter id=\"f\" filterUnits=\"userSpaceOnUse\" \
                               x=\"-5000\" \
    y=\"-5000\" width=\"10000\" height=\"10000\"><feOffset dx=\"1\"/>\
                               </filter>\
    <g transform=\"rotate(45 100 100)\" filter=\"url(#f)\"><rect \
                               x=\"-5000\" y=\"-5000\" \
    width=\"10000\" height=\"10000\"/></g></svg>";

/// The picture filled with a pattern whose tile is 6000 units square: resvg
/// draws the tile whole at the scale it is used at, however large.
pub const PATTERN_TILE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
                                width=\"200\" \
    height=\"200\"><pattern id=\"p\" width=\"6000\" height=\"6000\" \
    patternUnits=\"userSpaceOnUse\"><rect width=\"10\" height=\"10\" \
                                fill=\"#0f0\"/></pattern>\
    <rect width=\"200\" height=\"200\" fill=\"url(#p)\"/></svg>";

/// The picture filled with a small pattern holding [`NESTED_WIDE`]'s
/// groups: their layers are bounded by the drawing, not by the tile.
pub const PATTERN_LAYERS: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" \
                                  width=\"200\" \
    height=\"200\"><filter id=\"f\" filterUnits=\"userSpaceOnUse\" \
                                  x=\"-5000\" \
    y=\"-5000\" width=\"10000\" height=\"10000\"><feOffset dx=\"1\"/>\
                                  </filter>\
    <pattern id=\"p\" width=\"64\" height=\"64\" \
                                  patternUnits=\"userSpaceOnUse\">\
    <g filter=\"url(#f)\"><g filter=\"url(#f)\"><rect x=\"-5000\" \
                                  y=\"-5000\" width=\"10000\" \
    height=\"10000\"/></g></g></pattern><rect width=\"200\" \
                                  height=\"200\" fill=\"url(#p)\"/></svg>";

/// A 1000 by 1000 picture of `uses` squares of 100 units, laid out ten by
/// ten, each painted with one busy pattern: a tile of 400 units holding
/// fifty half-transparent squares as large as it. resvg draws the tile
/// again for every square it paints.
pub fn patterned(uses: usize) -> String {
    let content = "<rect width=\"400\" height=\"400\" fill=\"#0f0\" \
                   fill-opacity=\"0.5\"/>"
        .repeat(50);
    let squares: String = (0..uses)
        .map(|i| {
            let (x, y) = ((i % 10) * 100, (i / 10 % 10) * 100);
            format!(
                "<rect x=\"{x}\" y=\"{y}\" width=\"100\" height=\"100\" \
                 fill=\"url(#p)\"/>"
            )
        })
        .collect();
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1000\" \
         height=\"1000\"><pattern \
         id=\"p\" width=\"400\" height=\"400\" \
         patternUnits=\"userSpaceOnUse\">{content}</pattern>\
         {squares}</svg>"
    )
}

/// `bytes` in base64.
pub fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let at = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let n = at(0) << 16 | at(1) << 8 | at(2);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(
                    DIGITS[(n >> (18 - 6 * i) & 63) as usize],
                ));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A `side` by `side` picture of `count` shapes covering it whole, each
/// filled with `fill` (a colour, or `url(#…)` for one of `defs`) at half
/// opacity: every pixel drawn over `count` times.
pub fn covered(side: u32, count: usize, defs: &str, fill: &str) -> String {
    let square = format!(
        "<rect width=\"{side}\" height=\"{side}\" fill=\"{fill}\" \
         fill-opacity=\"0.5\"/>"
    );
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{side}\" \
         height=\"{side}\">\
         <defs>{defs}</defs>{}</svg>",
        square.repeat(count)
    )
}

/// The same with each square a half-opaque group of its own: drawn apart,
/// on a layer as large as the picture.
pub fn layered(side: u32, count: usize) -> String {
    let group = format!(
        "<g opacity=\"0.5\"><rect width=\"{side}\" height=\"{side}\" \
         fill=\"#f00\"/></g>"
    );
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{side}\" \
         height=\"{side}\">{}</svg>",
        group.repeat(count)
    )
}

/// A `side` by `side` picture of `count` pictures of 16 by 16 pixels, each
/// stretched over it whole.
pub fn pictured(side: u32, count: usize) -> String {
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_fn(16, 16, |x, y| {
        image::Rgba([(x * 16) as u8, (y * 16) as u8, 128, 255])
    })
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let picture = format!(
        "<image width=\"{side}\" height=\"{side}\" \
         href=\"data:image/png;base64,{}\"/>",
        base64(&png.into_inner())
    );
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{side}\" \
         height=\"{side}\">{}</svg>",
        picture.repeat(count)
    )
}

/// 500 half-opaque groups, one in another, around `small` half-opaque
/// groups of a pixel each: a document of many layers to count.
pub fn many_layers(small: usize) -> String {
    let mut svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"200\" \
                   height=\"200\">"
        .to_owned();
    svg.push_str(&"<g opacity=\"0.5\">".repeat(500));
    for i in 0..small {
        let (x, y) = (i % 200, (i / 200) % 200);
        svg.push_str(&format!(
            "<g opacity=\"0.5\"><rect x=\"{x}\" y=\"{y}\" width=\"1\" \
             height=\"1\"/></g>"
        ));
    }
    svg.push_str(&"</g>".repeat(500));
    svg.push_str("</svg>");
    svg
}
