// Browser scenarios run beside many others (every suite has its own Edge and Vite server). One that fails is
// tried once more from a fresh page before it counts as failed; a second failure is the result.
// CF_NO_RETRY=1 turns this off, to see every first failure.
export async function twice(attempt, name = "") {
  try { return await attempt(); }
  catch (error) {
    if (process.env.CF_NO_RETRY) throw error;
    console.error(`again after a failure${name ? ` in "${name}"` : ""}: ${String(error?.message ?? error).split("\n")[0]}`);
    return await attempt();
  }
}
