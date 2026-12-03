function main(): void {
  const xs = [1, 2, 3, 4];
  const doubled = xs.map(n => n * 2);
  let total = 0;
  for (const n of doubled) total += n;
  console.log(total);
}
main();
