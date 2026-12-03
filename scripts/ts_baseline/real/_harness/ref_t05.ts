type Shape = { kind: "circle"; r: number } | { kind: "rect"; w: number; h: number };
function area(s: Shape): number {
  switch (s.kind) {
    case "circle": return 3.14 * s.r * s.r;
    case "rect": return s.w * s.h;
  }
}
function main(): void {
  console.log(area({ kind: "circle", r: 2.0 }));
  console.log(area({ kind: "rect", w: 3.0, h: 4.0 }));
}
main();
