type Shape =
  | { kind: "circle"; r: number }
  | { kind: "rect"; w: number; h: number };

function area(s: Shape): number {
  switch (s.kind) {
    case "circle": {
      if (s.r < 0) {
        throw new Error(`circle radius must be >= 0, got ${s.r}`);
      }
      return 3.14 * s.r * s.r;
    }
    case "rect": {
      if (s.w < 0 || s.h < 0) {
        throw new Error(`rect dimensions must be >= 0, got w=${s.w}, h=${s.h}`);
      }
      return s.w * s.h;
    }
  }
}

async function main(): Promise<void> {
  const circleArea: number = area({ kind: "circle", r: 2.0 });
  const rectArea: number = area({ kind: "rect", w: 3.0, h: 4.0 });
  console.log(`circle area: ${circleArea}`);
  console.log(`rect area: ${rectArea}`);
}

main();
