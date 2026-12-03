function clampPct(v: number): number {
  if (v < 0 || v > 100) {
    throw new Error(`clampPct: value out of range [0, 100]: ${v}`);
  }
  const result: number = v;
  if (result < 0 || result > 100) {
    throw new Error(`clampPct: postcondition violated: ${result}`);
  }
  return result;
}

async function main(): Promise<void> {
  console.log(clampPct(50));
}

void main();
