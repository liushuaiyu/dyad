function isEligible(age: number, hasId: boolean): boolean {
  if (age < 0 || age > 150) {
    throw new Error(`age out of range: ${age}`);
  }
  return age >= 18 && hasId;
}

async function main(): Promise<void> {
  console.log(`isEligible(20, true) = ${isEligible(20, true)}`);
  console.log(`isEligible(16, true) = ${isEligible(16, true)}`);
  console.log(`isEligible(20, false) = ${isEligible(20, false)}`);
}

main();
