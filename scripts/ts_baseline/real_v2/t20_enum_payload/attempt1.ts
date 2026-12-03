type Status = { kind: "idle" } | { kind: "running"; n: number };

function label(s: Status): string {
  switch (s.kind) {
    case "idle":
      return "idle";
    case "running":
      return `running at ${s.n}`;
  }
}

async function main(): Promise<void> {
  console.log(label({ kind: "idle" }));
  console.log(label({ kind: "running", n: 3 }));
}

main();
