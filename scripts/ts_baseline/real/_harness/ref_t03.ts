function find(id: number): string | null {
  return id === 1 ? "Ada" : null;
}
function main(): void {
  const a = find(1);
  if (a !== null) console.log(a); else console.log("unknown");
  const b = find(2);
  if (b !== null) console.log(b); else console.log("unknown");
}
main();
