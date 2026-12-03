function report(name: string, score: number): string {
  if (typeof name !== "string" || name.length === 0) {
    throw new Error("name must be a non-empty string");
  }
  if (typeof score !== "number" || !Number.isFinite(score)) {
    throw new Error("score must be a finite number");
  }
  return `${name}: ${score}`;
}

async function main(): Promise<void> {
  console.log(report("Ada", 97.5));
}

void main();
