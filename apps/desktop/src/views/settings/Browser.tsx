import { app } from "../../api/index";
import { Button, Icon } from "../../ui/index";
import { Row, useAction, useEvent, useLoad } from "./shared";

export function Browser() {
  const data = useLoad(app.browserConnections);
  const { run, busy } = useAction();
  useEvent("browser-changed", e => data.set(e.connections));
  if (!data.value) return data.pending;
  return <>
    {data.value.map(b => <Row title={<span className="row"><Icon name="globe"/>{b.browser === "chrome" ? "Chrome" : "Edge"}</span>} key={b.browser}
      hint={b.connected ? "Connected · " + (b.extensionVersion ?? "this computer") : b.registered ? "Registered. Waiting for the extension." : "Connect to open the store page."}>
      <Button disabled={busy} onClick={() => run(async () => {
        await (b.registered ? app.browserDisconnect : app.browserConnect)({ browser: b.browser });
        data.reload();
      })}>{b.registered ? "Disconnect" : "Connect"}</Button></Row>)}
    <Row title="Extension settings" hint="In the browser, open ClipCatcher’s extension options to choose target vaults, site rules, properties and feed detection."/>
    <p>Pin the clip button or press <kbd>Alt+Shift+C</kbd> on a page.</p>
  </>;
}
