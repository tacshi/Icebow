// A surface that misbehaves: half a second after it starts it never returns.
import { host, mount, Text, View } from "nsh";

setTimeout(() => {
  void host.call("mayfly.spikeReport", { runaway: "starting to spin" });
  for (;;) {}
}, 500);

function App() {
  return (
    <View class="flex-1 bg-background p-4">
      <Text class="text-sm text-foreground">A surface that spins for ever.</Text>
    </View>
  );
}

mount(App);
