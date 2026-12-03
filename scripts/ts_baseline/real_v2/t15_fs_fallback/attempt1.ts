import { readFileSync } from "node:fs";

function readCfg(): string {
  try {
    const content: string = readFileSync("/nonexistent_dyad_cfg.txt", "utf-8");
    return content;
  } catch {
    return "default";
  }
}

async function main(): Promise<void> {
  console.log(readCfg());
}

void main();
