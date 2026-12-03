function main(): void {
  let s: number = 0;
  for (let i: number = 0; i < 10; i++) {
    if (i > 5) {
      s += i;
    }
  }
  console.log(s);
}

main();
