pub fn keyboard_visible(rgb: impl Fn(usize, usize) -> [u8; 3]) -> bool {
    // The original keyboard mixes light neutral keys and darker gray between them.
    let (mut light, mut dark, mut total) = (0, 0, 0);
    for y in (550..900).step_by(5) {
        for x in (5..635).step_by(5) {
            let pixel = rgb(x, y);
            let low = *pixel.iter().min().unwrap();
            let high = *pixel.iter().max().unwrap();
            light += usize::from(low >= 170 && high - low <= 36);
            dark += usize::from(high <= 168 && high - low <= 54);
            total += 1;
        }
    }
    light * 4 > total && dark * 4 > total
}

pub fn note_ink(rgb: impl Fn(usize, usize) -> [u8; 3]) -> usize {
    (198..232)
        .map(|y| {
            (62..111)
                .filter(|&x| rgb(x, y).into_iter().all(|c| c < 95))
                .count()
        })
        .sum()
}
