function findIdx(s: string, sub: string): number {
  return s.indexOf(sub);
}

async function main(): Promise<void> {
  const idx1: number = findIdx("hello", "lo");
  if (idx1 >= 0) {
    console.log(`at ${idx1}`);
  } else {
    console.log("not found");
  }

  const idx2: number = findIdx("hello", "z");
  if (idx2 >= 0) {
    console.log(`at ${idx2}`);
  } else {
    console.log("not found");
  }
}

main();
