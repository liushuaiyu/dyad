interface Rect {
  w: number;
  h: number;
}

function area(r: Rect): number {
  if (r.w < 0 || r.h < 0) {
    throw new Error(`Invalid rect dimensions: w=${r.w}, h=${r.h}`);
  }
  return r.w * r.h;
}

async function main(): Promise<void> {
  const rects: Rect[] = [
    { w: 3.0, h: 4.0 },
    { w: 2.0, h: 5.0 },
  ];

  let total: number = 0.0;
  for (const r of rects) {
    total += area(r);
  }

  console.log(total);
}

main();
