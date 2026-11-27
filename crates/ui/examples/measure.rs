//! Prints the bounding boxes of the caption icons in a rendered preview PNG.
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let img = image::open(path).unwrap().to_rgb8();
    let w = img.width();
    let bg = *img.get_pixel(900, 18);
    for i in 0..4u32 {
        let x0 = w - 46 * (4 - i);
        let (mut xs, mut ys) = (vec![], vec![]);
        for x in x0 + 3..x0 + 43 {
            for y in 3..34 {
                let p = img.get_pixel(x, y);
                let d: i32 = (0..3).map(|c| (p[c] as i32 - bg[c] as i32).abs()).sum();
                if d > 120 {
                    xs.push(x - x0);
                    ys.push(y);
                }
            }
        }
        let (x1, x2) = (*xs.iter().min().unwrap(), *xs.iter().max().unwrap());
        let (y1, y2) = (*ys.iter().min().unwrap(), *ys.iter().max().unwrap());
        println!("btn{i}: x {x1}..{x2} (cx {:.1})  y {y1}..{y2} (cy {:.1})", (x1 + x2) as f32 / 2.0, (y1 + y2) as f32 / 2.0);
    }
}
