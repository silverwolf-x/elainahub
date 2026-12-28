import { mount, signal, Text, View } from "nsh";
import { DataTable } from "./src/ui";

const picked = signal<number[]>([]);
const log = signal("");
const rows = [1, 2, 3].map((id) => ({ id, name: `Row${id}` }));

function App() {
  return (
    <View class="size-full">
      <Text>{`picked=${picked().join()};opened=${log()};`}</Text>
      <DataTable label="t" rows={rows} select={{ picked: picked(), onChange: picked.set, name: (row) => row.name }} onRow={(row) => log.set(row.name)}
        columns={[{ key: "name", title: "Name", width: 200, text: (row) => row.name }]} card={(row) => <Text>{row().name}</Text>} />
    </View>
  );
}
mount(() => <App />);
