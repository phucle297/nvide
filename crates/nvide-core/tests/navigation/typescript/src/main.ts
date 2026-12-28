import { double } from "./double";
import { type Area as Measure, Square, unit } from "./shapes";

function total<T extends Measure>(items: T[]): number {
  return items.reduce((sum, item) => sum + item.area(), 0);
}

const first = unit();
const second = new Square(3);
const side = second.side;
const sum = total([first, second]);
export const result = [double(sum), side];
