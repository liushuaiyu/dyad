function report(name: string, score: number): string {
  return `${name}: ${score}`;
}
function main(): void {
  console.log(report("Ada", 97.5));
}
main();
