import type { Area } from "./area";

/** A square with whole sides. */
export class Square implements Area {
  side: number;

  constructor(side: number) {
    this.side = side;
  }

  area(): number {
    return this.side * this.side;
  }
}

export default function unit(): Square {
  return new Square(1);
}
