type Result<T, E> = { ok: true; value: T } | { ok: false; error: E };

function inner(n: number): Result<number, string> {
  if (n > 0) {
    return { ok: true, value: n };
  }
  return { ok: false, error: "nonpositive" };
}

function outer(a: number, b: number): Result<number, string> {
  const ra: Result<number, string> = inner(a);
  if (!ra.ok) {
    return ra;
  }
  const rb: Result<number, string> = inner(b);
  if (!rb.ok) {
    return rb;
  }
  return { ok: true, value: ra.value + rb.value };
}

function printResult(r: Result<number, string>): void {
  if (r.ok) {
    console.log(`ok: ${r.value}`);
  } else {
    console.log(`error: ${r.error}`);
  }
}

async function main(): Promise<void> {
  printResult(outer(3, 4));
  printResult(outer(3, -1));
}

void main();
