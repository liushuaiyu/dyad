interface User {
  name: string;
  email: string;
}
function validateUser(u: User): string | null {
  if (u.name.length < 1 || u.name.length > 50) return "name 长度须在 1..=50";
  if (!u.email.includes("@")) return "email 格式非法";
  return null;
}
function greet(u: User): string {
  return `hi ${u.name}`;
}
function main(): void {
  const u: User = { name: "Ada", email: "ada@example.com" };
  console.log(validateUser(u));
  console.log(greet(u));
}
main();
