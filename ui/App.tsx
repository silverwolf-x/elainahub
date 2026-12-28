import { mount, UrlScheme, View } from "nsh";
import { Shell } from "./src/shell/Shell";
import { Panel } from "./src/tray/Panel";

mount(() => ((UrlScheme.url() ?? "").includes("panel=1") ? <View class="flex-1 items-center justify-center bg-muted"><View class="h-165 w-95 overflow-hidden"><Panel /></View></View> : <Shell />));
