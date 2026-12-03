async function main(): Promise<void> {
  const words: string[] = "alpha beta gamma".split(" ");
  let max: number = 0;
  for (const w of words) {
    if (w.length > max) {
      max = w.length;
    }
  }
  console.log(max);
}

main();
