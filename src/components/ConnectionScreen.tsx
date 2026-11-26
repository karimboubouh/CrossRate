import { useState } from "react";
import { Logo } from "./icons";

export function ConnectionScreen({
  initialUrl,
  error,
  connecting,
  onConnect,
  onDisconnect,
}: {
  initialUrl?: string;
  error: string | null;
  connecting: boolean;
  onConnect: (baseUrl: string, token: string) => void;
  onDisconnect?: () => void;
}) {
  const [url, setUrl] = useState(initialUrl ?? "");
  const [token, setToken] = useState("");

  return (
    <div className="app mobile connect-screen">
      <div className="connect-scroll">
        <div className="connect-brand">
          <Logo size={22} />
          <span>CrossRate</span>
        </div>
        <h1 className="connect-title">Connect your monitor</h1>
        <p className="connect-copy">
          CrossRate keeps watching the market on your private server, so alerts
          still arrive while this phone is locked.
        </p>

        <form
          className="connect-form"
          onSubmit={(event) => {
            event.preventDefault();
            if (url.trim() && token.trim()) onConnect(url, token);
          }}
        >
          <label className="connect-field">
            <span>Server URL</span>
            <input
              className="input wide"
              type="url"
              inputMode="url"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              placeholder="https://crossrate.example.com"
              value={url}
              onChange={(event) => setUrl(event.target.value)}
            />
          </label>

          <label className="connect-field">
            <span>Device token</span>
            <input
              className="input wide"
              type="password"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              placeholder="cr_…"
              value={token}
              onChange={(event) => setToken(event.target.value)}
            />
          </label>

          <div className="field-hint connect-hint">
            Create the token once with{" "}
            <code>crossrate-server device create --label phone</code>. The server
            stores only its hash; this phone keeps it in the system Keychain or
            Keystore.
          </div>

          {error ? <div className="error-text">{error}</div> : null}

          <button
            type="submit"
            className="btn primary connect-submit"
            disabled={connecting || !url.trim() || !token.trim()}
          >
            {connecting ? "Connecting…" : "Connect"}
          </button>
        </form>

        {onDisconnect ? (
          <button type="button" className="btn ghost connect-disconnect" onClick={onDisconnect}>
            Disconnect this phone
          </button>
        ) : null}

        <div className="connect-footnote">
          Only this phone's bearer token can read or change its monitor. There is
          no public signup.
        </div>
      </div>
    </div>
  );
}
