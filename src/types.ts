// Mirrors the serde structures in src-tauri/src/model.rs (camelCase over IPC).

export type LegSide = "buy" | "sell";
export type PublisherFilter = "any" | "merchant" | "user";
export type ThemeMode = "system" | "light" | "dark";

export interface Offer {
  advNo: string;
  userNo: string;
  nickname: string;
  userType: string;
  userIdentity: string;
  completionRate: number;
  positiveRate: number;
  monthOrders: number;
  activeSecs: number;
  price: number;
  minAmount: number;
  maxAmount: number;
  availableUsdt: number;
  payTypes: string[];
  payTimeLimit: number;
  isFavorite: boolean;
  suspicious: boolean;
}

export interface LegView {
  side: LegSide;
  fiat: string;
  best: Offer | null;
  offers: Offer[];
  fetched: number;
  passed: number;
  total: number;
  error: string | null;
  payMethods: string[];
}

export interface Feasible {
  ok: boolean;
  reason: string;
  usdtMin: number;
  usdtMax: number;
  aMin: number;
  aMax: number;
  bMin: number;
  bMax: number;
}

export interface Snapshot {
  ts: number;
  rev: number;
  fiatA: string;
  fiatB: string;
  buy: LegView;
  sell: LegView;
  /** Gross cross rate of the best executable pair (before costs). */
  j: number | null;
  /** Rate after the configured costs at `quoteAmount`; what the alert uses. */
  jNet: number | null;
  quoteAmount: number;
  /** 0..100 rank of `j` among the last `historyDays` of executable rates. */
  percentile: number | null;
  /** Rate at the configured peak percentile (where the "top band" starts). */
  peakRate: number | null;
  historyHours: number;
  peakOk: boolean;
  jSecond: number | null;
  fragile: boolean;
  threshold: number;
  mid: number | null;
  midSource: string;
  midAgeSecs: number;
  spreadPct: number | null;
  alertActive: boolean;
  alertSince: number | null;
  alertCount: number;
  feasible: Feasible;
  rateMet: boolean;
  stale: boolean;
  error: string | null;
  nextPollMs: number;
  refreshSecs: number;
  alertBadge: boolean;
  alertSound: boolean;
  alertNotification: boolean;
  soundName: string;
}

export interface SideFilters {
  publisher: PublisherFilter;
  minCompletionRate: number;
  minPositiveRate: number;
  minMonthOrders: number;
  onlineOnly: boolean;
  onlineWithinSecs: number;
  payTypes: string[];
}

export interface Settings {
  fiatA: string;
  fiatB: string;
  threshold: number;
  refreshSecs: number;
  buyMinAmount: number;
  buyMaxAmount: number;
  sellMinAmount: number;
  sellMaxAmount: number;
  buyFilters: SideFilters;
  sellFilters: SideFilters;
  favoriteBuyUsers: string[];
  favoriteSellUsers: string[];
  alertNotification: boolean;
  alertSound: boolean;
  alertBadge: boolean;
  soundName: string;
  notifyAmount: number;
  midOverride: number | null;
  outlierPct: number;
  launchAtLogin: boolean;
  theme: ThemeMode;
  costPct: number;
  fixedCostB: number;
  hysteresisPct: number;
  peakPercentile: number;
  historyDays: number;
  requireRobust: boolean;
  renotifyStepPct: number;
}

export interface Trade {
  ts: number;
  fiatA: string;
  fiatB: string;
  amountA: number;
  amountB: number;
  quotedNet: number | null;
  quotedGross: number | null;
  mid: number | null;
}

export interface TradeStats {
  count: number;
  totalA: number;
  totalB: number;
  realizedRate: number | null;
  slippagePct: number | null;
  gainVsMidB: number | null;
  last: Trade | null;
}

export interface FiatInfo {
  code: string;
  name: string;
}

export type Platform = "macos" | "ios" | "android";

export interface ConnectionStatus {
  configured: boolean;
  connected: boolean;
  baseUrl: string | null;
  lastSuccessMs: number | null;
  lastError: string | null;
}

export interface MonitorHealth {
  state: "starting" | "polling" | "ok" | "error" | "revoked" | "offline" | "stopped" | string;
  revision: number;
  lastPollMs: number | null;
  lastSuccessMs: number | null;
  nextPollMs: number | null;
  lastError: string | null;
  stale: boolean;
}

export interface PushState {
  permission: "granted" | "denied" | "prompt" | "unknown" | "unsupported" | string;
  registered: boolean;
  ntfyTopic: string | null;
  ntfyEnabled: boolean;
}

export interface NotificationOpen {
  eventId: string;
  observationTs: number | null;
}
