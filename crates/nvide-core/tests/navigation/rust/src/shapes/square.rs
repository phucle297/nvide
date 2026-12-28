use crate::area::Area;

/// A square with whole sides.
pub struct Square {
    pub side: u32,
}

impl Square {
    pub fn new(side: u32) -> Self {
        Self { side }
    }
}

impl Area for Square {
    fn area(&self) -> u32 {
        self.side * self.side
    }
}
