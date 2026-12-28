mod area;
mod shapes;

use area::Area as Measure;
use shapes::{unit, Square};

macro_rules! twice {
    ($value:expr) => {
        $value + $value
    };
}

fn total<T: Measure>(items: &[T]) -> u32 {
    items.iter().map(|item| item.area()).sum()
}

fn main() {
    let first = unit();
    let second = Square::new(3);
    let side = second.side;
    let sum = total(&[first, second]);
    let doubled = twice!(sum);
    println!("{doubled} {side}");
}
