function clean(name: string): string {
  return name.trim().replaceAll(" ", "_");
}

async function main(): Promise<void> {
  console.log(clean("  Ada Lovelace  "));
}

void main();
