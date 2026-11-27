import { useEffect, useMemo, useState } from "react";
import { onBackButtonPress } from "@tauri-apps/api/app";
import type {
  ConnectionStatus,
  FiatInfo,
  LegSide,
  MonitorHealth,
  PublisherFilter,
  PushState,
  Settings,
  SideFilters,
} from "../types";
import { api, SOUNDS } from "../lib/api";
import { fmtAge, prettyPayType } from "../lib/format";
import { FiatPicker } from "./FiatPicker";
import { Field, NumField, Section, Segmented, Toggle } from "./ui";
import { ArrowRightIcon, BackIcon, SwapIcon } from "./icons";

type Tab = "pair" | "trade" | "filters" | "alerts";

const TABS: { id: Tab; label: string }[] = [
  { id: "pair", label: "Pair" },
  { id: "trade", label: "Trade" },
  { id: "filters", label: "Filters" },
  { id: "alerts", label: "Alerts" },
];

type DiscoveryStatus = "idle" | "loading" | "ready" | "error";

const PUBLISHER_OPTIONS: { value: PublisherFilter; label: string }[] = [
  { value: "any", label: "Any" },
  { value: "merchant", label: "Pro" },
  { value: "user", label: "User" },
];

/** 0.905 renders as "90.5" instead of being rounded to "91". */
function pctValue(rate: number): number {
  return Math.round(rate * 10_000) / 100;
}

function sideKey(side: LegSide): "buyFilters" | "sellFilters" {
  return side === "buy" ? "buyFilters" : "sellFilters";
}

function favKey(side: LegSide): "favoriteBuyUsers" | "favoriteSellUsers" {
  return side === "buy" ? "favoriteBuyUsers" : "favoriteSellUsers";
}

function FilterBlock({
  side,
  fiat,
  filters,
  payMethods,
  discovery,
  onRetry,
  onChange,
}: {
  side: LegSide;
  fiat: string;
  filters: SideFilters;
  payMethods: string[];
  discovery: DiscoveryStatus;
  onRetry: () => void;
  onChange: (patch: Partial<SideFilters>) => void;
}) {
  const label = side === "buy" ? `Buy leg · ${fiat}` : `Sell leg · ${fiat}`;

  const togglePay = (method: string) => {
    const next = filters.payTypes.includes(method)
      ? filters.payTypes.filter((item) => item !== method)
      : [...filters.payTypes, method];
    onChange({ payTypes: next });
  };

  return (
    <div className="section">
      <h3 className="section-title">{label}</h3>

      <Field label="Publisher" hint="Merchant = Binance-verified pro merchant">
        <Segmented
          value={filters.publisher}
          options={PUBLISHER_OPTIONS}
          onChange={(publisher) => onChange({ publisher })}
        />
      </Field>

      <Field label="Min completion rate" hint="30-day order completion">
        <NumField
          value={pctValue(filters.minCompletionRate)}
          onChange={(percent) => onChange({ minCompletionRate: Math.min(100, Math.max(0, percent)) / 100 })}
          step={1}
          min={0}
          max={100}
          pct
        />
      </Field>

      <Field label="Min positive feedback" hint="Leave 0 to ignore this filter">
        <NumField
          value={pctValue(filters.minPositiveRate)}
          onChange={(percent) => onChange({ minPositiveRate: Math.min(100, Math.max(0, percent)) / 100 })}
          step={1}
          min={0}
          max={100}
          pct
        />
      </Field>

      <Field label="Min 30-day orders">
        <NumField
          value={filters.minMonthOrders}
          onChange={(minMonthOrders) => onChange({ minMonthOrders: Math.max(0, Math.round(minMonthOrders)) })}
          step={5}
          min={0}
        />
      </Field>

      <Field label="Online only" hint={`Active within ${Math.round(filters.onlineWithinSecs / 60)} min`}>
        <Toggle on={filters.onlineOnly} onChange={(onlineOnly) => onChange({ onlineOnly })} />
      </Field>

      {filters.onlineOnly ? (
        <Field label="Online window" hint="Minutes since the advertiser was last active">
          <NumField
            value={Math.round(filters.onlineWithinSecs / 60)}
            onChange={(minutes) => onChange({ onlineWithinSecs: minutes * 60 })}
            invalid={filters.onlineWithinSecs < 30 || filters.onlineWithinSecs > 86_400}
            step={5}
            min={1}
            max={1440}
            pct
          />
        </Field>
      ) : null}

      <div className="field" style={{ alignItems: "flex-start" }}>
        <div>
          <div className="field-label">Payment methods</div>
          <div className="field-hint">
            {filters.payTypes.length === 0
              ? "Any method accepted"
              : `${filters.payTypes.length} selected`}
          </div>
        </div>
      </div>
      <div className="chips">
        {discovery === "loading" ? (
          <span className="field-hint">Loading methods…</span>
        ) : discovery === "error" ? (
          <span className="field-hint">
            Couldn’t load payment methods.{" "}
            <button type="button" className="chip add" onClick={onRetry}>
              retry
            </button>
          </span>
        ) : payMethods.length === 0 ? (
          <span className="field-hint">This currency reports no payment methods.</span>
        ) : (
          payMethods.map((method) => (
            <button
              key={method}
              type="button"
              className={`chip${filters.payTypes.includes(method) ? " on" : ""}`}
              onClick={() => togglePay(method)}
            >
              {prettyPayType(method)}
            </button>
          ))
        )}
        {filters.payTypes.length > 0 ? (
          <button type="button" className="chip add" onClick={() => onChange({ payTypes: [] })}>
            clear
          </button>
        ) : null}
      </div>
    </div>
  );
}

export function SettingsPanel({
  settings,
  fiats,
  onSave,
  onClose,
  onTest,
  saving,
  error,
  initialTab,
  onEdit,
  version,
  isMobile = false,
  health,
  connection,
  pushState,
  onEnablePush,
  onEnableNtfy,
  onDisconnect,
}: {
  settings: Settings;
  fiats: FiatInfo[];
  onSave: (next: Settings) => void;
  onClose: () => void;
  onTest: (sound: string) => void;
  saving: boolean;
  error: string | null;
  initialTab?: string;
  onEdit?: () => void;
  version?: string;
  isMobile?: boolean;
  health?: MonitorHealth | null;
  connection?: ConnectionStatus | null;
  pushState?: PushState | null;
  onEnablePush?: () => void;
  onEnableNtfy?: () => void;
  onDisconnect?: () => void;
}) {
  const startTab: Tab = TABS.some((item) => item.id === initialTab)
    ? (initialTab as Tab)
    : "pair";
  const [tab, setTab] = useState<Tab>(startTab);
  const [draft, setDraft] = useState<Settings>(settings);
  const [picking, setPicking] = useState<LegSide | null>(null);
  const [discovery, setDiscovery] = useState<{
    status: DiscoveryStatus;
    buy: string[];
    sell: string[];
  }>({ status: "idle", buy: [], sell: [] });
  const [discoveryToken, setDiscoveryToken] = useState(0);

  useEffect(() => {
    setDraft(settings);
  }, [settings]);

  // Android Back closes the currency picker first, then settings. The main
  // screen keeps the platform's normal back-to-exit behaviour.
  useEffect(() => {
    if (!isMobile) return;
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void onBackButtonPress(() => {
      if (picking) setPicking(null);
      else onClose();
    })
      .then((listener) => {
        if (cancelled) listener.unregister();
        else unlisten = () => void listener.unregister();
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [isMobile, picking, onClose]);

  // Discover the payment methods that actually exist for these currencies.
  useEffect(() => {
    if (tab !== "filters") return;
    let cancelled = false;
    setDiscovery((prev) => ({ ...prev, status: "loading" }));
    void (async () => {
      try {
        const [buy, sell] = await Promise.all([
          api.discoverPayMethods(draft.fiatA, "buy"),
          api.discoverPayMethods(draft.fiatB, "sell"),
        ]);
        if (!cancelled) setDiscovery({ status: "ready", buy, sell });
      } catch {
        if (!cancelled) setDiscovery({ status: "error", buy: [], sell: [] });
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [tab, draft.fiatA, draft.fiatB, discoveryToken]);

  const patch = (next: Partial<Settings>) => {
    onEdit?.();
    setDraft((prev) => ({ ...prev, ...next }));
  };

  const patchFilters = (side: LegSide, next: Partial<SideFilters>) => {
    onEdit?.();
    setDraft((prev) => ({
      ...prev,
      [sideKey(side)]: { ...prev[sideKey(side)], ...next },
    }));
  };

  const fiatName = (code: string) => fiats.find((fiat) => fiat.code === code)?.name ?? "";

  const dirty = useMemo(() => JSON.stringify(draft) !== JSON.stringify(settings), [draft, settings]);

  // Catch impossible values here: the backend clamps some of them silently,
  // which used to turn a cleared field into a default with no warning.
  const problems = useMemo(() => {
    const list: string[] = [];
    if (!(draft.threshold > 0)) list.push("Threshold must be greater than 0.");
    if (!(draft.refreshSecs >= 5 && draft.refreshSecs <= 600)) {
      list.push("Poll interval must be between 5 and 600 seconds.");
    }
    if (!(draft.notifyAmount > 0)) list.push("Alert trade size must be greater than 0.");
    if (!Number.isFinite(draft.outlierPct) || draft.outlierPct < 0 || draft.outlierPct > 50) {
      list.push("Outlier warning must be between 0 and 50%.");
    }
    for (const label of ["Buy", "Sell"] as const) {
      const band =
        label === "Buy"
          ? [draft.buyMinAmount, draft.buyMaxAmount]
          : [draft.sellMinAmount, draft.sellMaxAmount];
      if (band[0] < 0 || band[1] < 0) list.push(`${label} amounts cannot be negative.`);
      if (band[1] > 0 && band[1] < band[0]) {
        list.push(`${label} maximum must be at least the minimum.`);
      }
    }
    for (const [label, filters] of [
      ["Buy", draft.buyFilters],
      ["Sell", draft.sellFilters],
    ] as const) {
      if (filters.minCompletionRate < 0 || filters.minCompletionRate > 1) {
        list.push(`${label} completion rate must be between 0 and 100%.`);
      }
      if (filters.minPositiveRate < 0 || filters.minPositiveRate > 1) {
        list.push(`${label} positive feedback must be between 0 and 100%.`);
      }
      if (filters.minMonthOrders < 0) list.push(`${label} order count cannot be negative.`);
      if (filters.onlineWithinSecs < 30 || filters.onlineWithinSecs > 86_400) {
        list.push(`${label} online window must be between 0.5 and 1,440 minutes.`);
      }
    }
    return list;
  }, [draft]);

  const clearFavorites = (side: LegSide) => {
    onEdit?.();
    setDraft((prev) => ({ ...prev, [favKey(side)]: [] }));
  };

  return (
    <div className="settings">
      <div className="header">
        <button type="button" className="icon-btn" title="Back" onClick={onClose}>
          <BackIcon />
        </button>
        <span className="brand" style={{ marginLeft: 2 }}>
          Settings
        </span>
        <span className="header-spacer" />
        <div className="tabs">
          {TABS.map((item) => (
            <button
              key={item.id}
              type="button"
              className={`tab${tab === item.id ? " active" : ""}`}
              onClick={() => setTab(item.id)}
            >
              {item.label}
            </button>
          ))}
        </div>
      </div>

      <div className="settings-scroll">
        {tab === "pair" ? (
          <>
            <Section title="Currency pair">
              <div className="pair-fields">
                <button type="button" className="currency-btn" onClick={() => setPicking("buy")}>
                  <span className="code">{draft.fiatA}</span>
                  <span className="name">{fiatName(draft.fiatA) || "Currency A"}</span>
                </button>
                <button
                  type="button"
                  className="swap-btn"
                  title="Swap currencies"
                  onClick={() => patch({ fiatA: draft.fiatB, fiatB: draft.fiatA })}
                >
                  <SwapIcon />
                </button>
                <button type="button" className="currency-btn" onClick={() => setPicking("sell")}>
                  <span className="code">{draft.fiatB}</span>
                  <span className="name">{fiatName(draft.fiatB) || "Currency B"}</span>
                </button>
              </div>
              <div className="field-hint" style={{ display: "flex", alignItems: "center", gap: 5 }}>
                Buy USDT with {draft.fiatA}
                <ArrowRightIcon size={10} />
                sell USDT for {draft.fiatB}
              </div>
            </Section>

            <Section title="Alert threshold">
              <Field
                label="Threshold R"
                hint={`Alert when 1 ${draft.fiatA} buys at least this many ${draft.fiatB}`}
              >
                <NumField
                  value={draft.threshold}
                  onChange={(threshold) => patch({ threshold })}
                  step={0.001}
                />
              </Field>
              <Field
                label="Mid-market override"
                hint="0 = auto-fetch the reference rate"
              >
                <NumField
                  value={draft.midOverride ?? 0}
                  onChange={(value) => patch({ midOverride: value > 0 ? value : null })}
                  step={0.0001}
                />
              </Field>
              <Field
                label="Outlier warning"
                hint="Flag offers this far from the book median"
              >
                <NumField
                  value={draft.outlierPct}
                  onChange={(outlierPct) => patch({ outlierPct })}
                  step={0.5}
                  min={0}
                  max={50}
                  pct
                />
              </Field>
            </Section>

            <Section title="Appearance">
              <Field
                label="Theme"
                hint={isMobile ? "System follows your device appearance" : "System follows your macOS appearance"}
              >
                <Segmented
                  value={draft.theme}
                  options={[
                    { value: "system", label: "System" },
                    { value: "light", label: "Light" },
                    { value: "dark", label: "Dark" },
                  ]}
                  onChange={(theme) => patch({ theme })}
                />
              </Field>
            </Section>

            <Section title="Refresh">
              <Field label="Poll interval" hint="Seconds between Binance P2P checks">
                <NumField
                  value={draft.refreshSecs}
                  onChange={(refreshSecs) => patch({ refreshSecs })}
                  invalid={!(draft.refreshSecs >= 5 && draft.refreshSecs <= 600)}
                  step={5}
                  min={5}
                  max={600}
                  pct
                />
              </Field>
            </Section>
          </>
        ) : null}

        {tab === "trade" ? (
          <>
            <Section title={`Buy leg · amounts in ${draft.fiatA}`}>
              <Field label="Minimum trade">
                <NumField
                  value={draft.buyMinAmount}
                  onChange={(buyMinAmount) => patch({ buyMinAmount })}
                  step={100}
                />
              </Field>
              <Field label="Maximum trade" hint="0 = no upper limit">
                <NumField
                  value={draft.buyMaxAmount}
                  onChange={(buyMaxAmount) => patch({ buyMaxAmount })}
                  step={100}
                />
              </Field>
            </Section>

            <Section title={`Sell leg · amounts in ${draft.fiatB}`}>
              <Field label="Minimum trade">
                <NumField
                  value={draft.sellMinAmount}
                  onChange={(sellMinAmount) => patch({ sellMinAmount })}
                  step={100}
                />
              </Field>
              <Field label="Maximum trade" hint="0 = no upper limit">
                <NumField
                  value={draft.sellMaxAmount}
                  onChange={(sellMaxAmount) => patch({ sellMaxAmount })}
                  step={100}
                />
              </Field>
            </Section>

            <div className="banner warn" style={{ margin: 0 }}>
              <span className="banner-icon">!</span>
              <span>
                The app intersects both bands in USDT. An alert only fires when a size
                exists that satisfies the buy leg and the sell leg at once.
              </span>
            </div>

            <Section title="Favorite users">
              <Field
                label={`Buy-side favorites · ${draft.fiatA}`}
                hint={isMobile ? "Star an offer in the list to add it" : "Star an offer in the popup to add it"}
              >
                <button type="button" className="btn ghost small" onClick={() => clearFavorites("buy")}>
                  {draft.favoriteBuyUsers.length} · clear
                </button>
              </Field>
              <Field label={`Sell-side favorites · ${draft.fiatB}`} hint="Highlighted, not filter-bypassing">
                <button type="button" className="btn ghost small" onClick={() => clearFavorites("sell")}>
                  {draft.favoriteSellUsers.length} · clear
                </button>
              </Field>
            </Section>
          </>
        ) : null}

        {tab === "filters" ? (
          <>
            <FilterBlock
              side="buy"
              fiat={draft.fiatA}
              filters={draft.buyFilters}
              payMethods={discovery.buy}
              discovery={discovery.status}
              onRetry={() => setDiscoveryToken((token) => token + 1)}
              onChange={(next) => patchFilters("buy", next)}
            />
            <FilterBlock
              side="sell"
              fiat={draft.fiatB}
              filters={draft.sellFilters}
              payMethods={discovery.sell}
              discovery={discovery.status}
              onRetry={() => setDiscoveryToken((token) => token + 1)}
              onChange={(next) => patchFilters("sell", next)}
            />
          </>
        ) : null}

        {tab === "alerts" ? (
          <>
            <Section title="Alert type">
              <Field label="System notification">
                <Toggle
                  on={draft.alertNotification}
                  onChange={(alertNotification) => patch({ alertNotification })}
                />
              </Field>
              <Field label={isMobile ? "Notification sound" : "Sound"}>
                <Toggle on={draft.alertSound} onChange={(alertSound) => patch({ alertSound })} />
              </Field>
              {!isMobile ? (
                <Field label="Menu bar badge" hint="Green icon + live rate in the bar">
                  <Toggle on={draft.alertBadge} onChange={(alertBadge) => patch({ alertBadge })} />
                </Field>
              ) : null}
            </Section>

            <Section title="Alert trade size">
              <Field
                label={`Amount in ${draft.fiatA}`}
                hint="Used in the notification, e.g. “10,000 AED buys …”"
              >
                <NumField
                  value={draft.notifyAmount}
                  onChange={(notifyAmount) => patch({ notifyAmount })}
                  step={1000}
                  min={1}
                  invalid={!(draft.notifyAmount > 0)}
                />
              </Field>
            </Section>

            {!isMobile ? (
              <Section title="Sound">
                <Field label="Alert sound">
                  <select
                    className="input wide"
                    value={draft.soundName}
                    onChange={(event) => patch({ soundName: event.target.value })}
                    style={{ textAlign: "left" }}
                  >
                    {SOUNDS.map((sound) => (
                      <option key={sound} value={sound}>
                        {sound}
                      </option>
                    ))}
                  </select>
                </Field>
                <Field label="Preview" hint="Plays the selected sound">
                  <button
                    type="button"
                    className="btn ghost small"
                    onClick={() => onTest(draft.soundName)}
                  >
                    Test alert
                  </button>
                </Field>
              </Section>
            ) : (
              <Section title="Test">
                <Field label="Test notification" hint="Delivered through your server">
                  <button type="button" className="btn ghost small" onClick={() => onTest("Glass")}>
                    Send test alert
                  </button>
                </Field>
              </Section>
            )}

            <Section title="Behaviour">
              {!isMobile ? (
                <Field label="Launch at login" hint="Start monitoring automatically">
                  <Toggle
                    on={draft.launchAtLogin}
                    onChange={(launchAtLogin) => patch({ launchAtLogin })}
                  />
                </Field>
              ) : null}
              <div className="field-hint" style={{ paddingTop: 6 }}>
                Alerts fire once when the cross rate crosses above R, then stay quiet
                until it drops below R again.
              </div>
            </Section>

            {isMobile ? (
              <Section title="Server">
                <Field label="Monitor URL">
                  <span className="server-value num">{connection?.baseUrl ?? "not connected"}</span>
                </Field>
                <Field label="Monitor state">
                  <span className="server-value">
                    {health?.state ?? "waiting"}
                    {health?.revision ? ` · rev ${health.revision}` : ""}
                  </span>
                </Field>
                <Field
                  label="Notifications"
                  hint={
                    pushState?.permission === "denied"
                      ? "Denied in system settings"
                      : pushState?.registered && !pushState?.ntfyEnabled
                        ? "Token registered with the server"
                        : pushState?.ntfyEnabled
                          ? "Using the free ntfy fallback"
                          : "Permission or token still pending"
                  }
                >
                  <button
                    type="button"
                    className="btn ghost small"
                    onClick={onEnablePush}
                    disabled={!onEnablePush}
                  >
                    {pushState?.permission === "granted" ? "Refresh" : "Enable"}
                  </button>
                </Field>
                <Field
                  label="Free fallback (ntfy)"
                  hint="No Apple/Firebase account. Install ntfy and subscribe once."
                >
                  <button
                    type="button"
                    className="btn ghost small"
                    onClick={onEnableNtfy}
                    disabled={!onEnableNtfy}
                  >
                    {pushState?.ntfyEnabled ? "Refresh topic" : "Use ntfy"}
                  </button>
                </Field>
                {pushState?.ntfyEnabled && pushState.ntfyTopic ? (
                  <div className="field-hint" style={{ paddingTop: 4 }}>
                    Subscribe to <code>{pushState.ntfyTopic}</code> in the ntfy app.
                    Tapping an alert opens CrossRate.
                  </div>
                ) : null}
                <Field label="Last data" hint={health?.lastError ?? undefined}>
                  <span className="server-value">
                    {health?.lastSuccessMs
                      ? `${fmtAge((Date.now() - health.lastSuccessMs) / 1000)} ago`
                      : "—"}
                  </span>
                </Field>
                <Field label="Connection" hint="The token stays in Keychain / Keystore on this phone">
                  <button
                    type="button"
                    className="btn ghost small"
                    onClick={onDisconnect}
                    disabled={!onDisconnect}
                  >
                    Disconnect
                  </button>
                </Field>
              </Section>
            ) : null}
          </>
        ) : null}

        {problems.length > 0 ? (
          <div className="error-text">
            {problems.map((problem) => (
              <div key={problem}>{problem}</div>
            ))}
          </div>
        ) : error ? (
          <div className="error-text">{error}</div>
        ) : null}
      </div>

      <div className="settings-footer">
        <button type="button" className="btn ghost" onClick={onClose}>
          Cancel
        </button>
        {version ? <span className="version-tag">v{version}</span> : null}
        <span className="spacer" />
        <button
          type="button"
          className="btn primary"
          disabled={saving || !dirty || problems.length > 0}
          onClick={() => {
            if (problems.length === 0) onSave(draft);
          }}
        >
          {saving ? "Saving…" : dirty ? "Save changes" : "Saved"}
        </button>
      </div>

      {picking ? (
        <FiatPicker
          title={picking === "buy" ? "Currency A" : "Currency B"}
          fiats={fiats}
          selected={picking === "buy" ? draft.fiatA : draft.fiatB}
          exclude={picking === "buy" ? draft.fiatB : draft.fiatA}
          onPick={(code) => {
            // Methods are per-currency: stale selections would silently filter
            // every offer out on the new pair.
            patch(
              picking === "buy"
                ? {
                    fiatA: code,
                    buyFilters: { ...draft.buyFilters, payTypes: [] },
                  }
                : {
                    fiatB: code,
                    sellFilters: { ...draft.sellFilters, payTypes: [] },
                  },
            );
            setPicking(null);
          }}
          onClose={() => setPicking(null)}
        />
      ) : null}
    </div>
  );
}
