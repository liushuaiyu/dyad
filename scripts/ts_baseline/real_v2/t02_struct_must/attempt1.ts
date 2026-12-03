interface User {
  name: string;
  email: string;
}

function validateUser(u: User): string | null {
  if (u.name.length < 1 || u.name.length > 50) {
    return `invalid name length: ${u.name.length} (must be 1..50)`;
  }
  if (!u.email.includes("@")) {
    return `invalid email: ${u.email} (must contain "@")`;
  }
  return null;
}

function greet(u: User): string {
  return `hi ${u.name}`;
}

async function main(): Promise<void> {
  const u: User = { name: "Ada", email: "ada@example.com" };
  const err: string | null = validateUser(u);
  if (err !== null) {
    console.log(`validation error: ${err}`);
    return;
  }
  console.log(greet(u));
}

void main();
