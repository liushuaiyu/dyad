async function job(): Promise<number> {
  return 21;
}
async function main(): Promise<void> {
  const n = await job();
  console.log(n * 2);
}
main();
