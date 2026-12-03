function clampPct(v: number): number {
  if (v < 0 || v > 100) throw new Error("v 须在 0..=100");
  return v;
}
function main(): void {
  console.log(clampPct(50));
}
main();
