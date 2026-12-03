async function main(): Promise<void> {
  const d: string = process.env.DYAD_UNSET_XYZ ?? "cpu";
  console.log(d);
}

void main();
