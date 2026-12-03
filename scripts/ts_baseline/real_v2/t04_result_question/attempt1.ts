type Result<T, E> = { ok: true; value: T } | { ok: false; error: E };

function checkAge(age: number): Result<number, string> {
  if (age < 0) {
    return { ok: false, error: "negative" };
  }
  return { ok: true, value: age };
}

function grow(n: number): Result<number, string> {
  const checked: Result<number, string> = checkAge(n);
  if (!checked.ok) {
    return { ok: false, error: checked.error };
  }
  return { ok: true, value: checked.value + 1 };
}

async function main(): Promise<void> {
  const r1: Result<number, string> = grow(5);
  if (r1.ok) {
    console.log(`grow(5) = ${r1.value}`);
  } else {
    console.log(`grow(5) error: ${r1.error}`);
  }

  const r2: Result<number, string> = grow(-1);
  if (r2.ok) {
    console.log(`grow(-1) = ${r2.value}`);
  } else {
    console.log(`grow(-1) error: ${r2.error}`);
  }
}

main();
