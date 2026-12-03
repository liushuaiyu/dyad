function main(): void {
  const d = process.env.DYAD_UNSET_XYZ ?? "cpu";
  console.log(d);
}
main();
