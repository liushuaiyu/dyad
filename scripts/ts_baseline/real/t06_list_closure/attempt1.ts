async function main(): Promise<void> {
  const xs: number[] = [1, 2, 3, 4];
  const doubled: number[] = xs.map((n: number): number => n * 2);

  let sum: number = 0;
  for (const n of doubled) {
    sum += n;
  }

  console.log(`总和: ${sum}`);
}

void main();
