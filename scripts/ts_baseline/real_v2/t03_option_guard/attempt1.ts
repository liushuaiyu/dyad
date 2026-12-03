function find(id: number): string | null {
  if (id === 1) {
    return "Ada";
  }
  return null;
}

async function main(): Promise<void> {
  const id1: number = 1;
  const result1: string | null = find(id1);
  if (result1 !== null) {
    console.log(`id=${id1}: ${result1}`);
  } else {
    console.log(`id=${id1}: unknown`);
  }

  const id2: number = 2;
  const result2: string | null = find(id2);
  if (result2 !== null) {
    console.log(`id=${id2}: ${result2}`);
  } else {
    console.log(`id=${id2}: unknown`);
  }
}

main();
