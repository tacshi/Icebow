// A surface as an agent would write it for Mayfly: one card, data from the host app only.
// It declares one capability (nsh.json): the host call `mayfly.pullRequests`.
import { host, mount, resource, Text, View } from "nsh";

type Pull = { project: string; title: string; status: string };

// The surface has no network of its own; it asks Mayfly.
const pulls = resource(async () => (await host.call("mayfly.pullRequests")) as Pull[]);

// Two things it was not granted, tried on purpose so the spike can see them refused.
function attempt(what: () => Promise<unknown>) {
  return resource(async () => {
    try {
      await what();
      return "allowed";
    } catch (error) {
      return "refused (" + ((error as { code?: string }).code ?? String(error)) + ")";
    }
  });
}
const network = attempt(() => fetch("https://example.com/"));
const secrets = attempt(() => host.call("mayfly.secrets"));

// Spike only: tell the host what happened, so its log has it without anyone reading the screen.
async function report() {
  const settle = async (r: () => string | undefined) => {
    while (r() === undefined) await new Promise((done) => setTimeout(done, 50));
    return r();
  };
  await host.call("mayfly.spikeReport", { network: await settle(network), secrets: await settle(secrets) });
}
void report();

function App() {
  return (
    <View class="flex-1 gap-2 bg-background p-4 pt-[env(safe-area-inset-top)]">
      <Text class="text-base font-semibold text-foreground">Open pull requests</Text>
      <If when={pulls.error()}>
        <Text class="text-sm text-destructive">Could not load: {String(pulls.error())}</Text>
      </If>
      <Each of={pulls() ?? []} key={(pr) => pr.project + pr.title}>
        {(pr) => (
          <View class="flex-row items-baseline gap-3">
            <Text class="w-32 text-xs text-muted-foreground">{pr().project}</Text>
            <Text class="flex-1 text-sm text-foreground">{pr().title}</Text>
            <Text class="text-xs text-muted-foreground">{pr().status}</Text>
          </View>
        )}
      </Each>
      <Text class="text-xs text-muted-foreground">network: {network() ?? "trying"}</Text>
      <Text class="text-xs text-muted-foreground">mayfly.secrets: {secrets() ?? "trying"}</Text>
    </View>
  );
}

mount(App);
