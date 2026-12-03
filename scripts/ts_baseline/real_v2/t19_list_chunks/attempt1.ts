function chunk(arr: number[], n: number): number[][] {
  if (!Number.isInteger(n) || n <= 0) {
    throw new Error(`chunk size must be a positive integer, got ${n}`);
  }

  const result: number[][] = [];
  for (let i = 0; i < arr.length; i += n) {
    result.push(arr.slice(i, i + n));
  }
  return result;
}

async function main(): Promise<void> {
  const arr: number[] = [1, 2, 3, 4, 5];
  const groups: number[][] = chunk(arr, 2);

  for (const g of groups) {
    console.log(`chunk ${g.length}`);
  }
}

void main();
