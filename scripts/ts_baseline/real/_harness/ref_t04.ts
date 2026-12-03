type Result<T, E> = { ok: true; value: T } | { ok: false; error: E };
function checkAge(age: number): Result<number, string> {
  return age < 0 ? { ok: false, error: "negative" } : { ok: true, value: age };
}
function grow(n: number): Result<number, string> {
  const r = checkAge(n);
  if (!r.ok) return r;
  return { ok: true, value: r.value + 1 };
}
function main(): void {
  const a = grow(5);
  if (a.ok) console.log(a.value); else console.log(a.error);
  const b = grow(-1);
  if (b.ok) console.log(b.value); else console.log(b.error);
}
main();
