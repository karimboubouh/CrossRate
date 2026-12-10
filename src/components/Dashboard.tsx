import { useState } from "react";
import type { LegView, MonitorHealth, Offer, Settings, Snapshot } from "../types";
import { api } from "../lib/api";
import {
  fmtAge,
  fmtAmount,
  fmtCount,
  fmtGrouped,
  fmtPct,
  fmtRate,
  fmtRatePct,
  prettyPayType,
} from "../lib/format";
import { GearIcon, Logo, RefreshIcon, StarIcon, WarnIcon } from "./icons";

/* ------------------------------------------------------------------ gauge -- */

function RateGauge({ j, threshold, mid }: { j: number | null; threshold: number; mid: number | null }) {
  const points = [j, threshold, mid].filter((value): value is number => value != null && isFinite(value) && value > 0);
  const low = Math.min(...points);
  const high = Math.max(...points);
  const span = high - low || Math.max(high * 0.02, 1e-6);
  const floor = low - span * 0.35;
  const ceiling = high + span * 0.35;
  const pos = (value: number) => ((value - floor) / (ceiling - floor)) * 100;

  return (
    <div className="gauge">
      <div className="gauge-track">
        {j != null ? <div className="gauge-fill" style={{ width: `${Math.max(1.5, Math.min(100, pos(j)))}%` }} /> : null}
        {mid != null ? (
          <div
            className="gauge-mark mid"
            style={{ left: `${pos(mid)}%` }}
            title={`Mid-market ${fmtRate(mid)} (a bank or remittance service pays less)`}
          />
        ) : null}
        <div
          className="gauge-mark threshold"
          style={{ left: `${pos(threshold)}%` }}
          title={`Your target ${fmtRate(threshold)}`}
        />
      </div>
      <div className="gauge-legend">
        <span className="item">
          <span className="swatch" style={{ background: "var(--label-3)" }} />
          mid {fmtRate(mid)}
        </span>
        <span className="item">
          <span className="swatch" style={{ background: "var(--label)" }} />
          target {fmtRate(threshold)}
        </span>
      </div>
    </div>
  );
}

/* -------------------------------------------------------------- leg card -- */

function LegCard({ leg, favorites }: { leg: LegView; favorites: string[] }) {
  const isBuy = leg.side === "buy";
  const best = leg.best;
  const noOffers = leg.passed === 0 && leg.offers.length === 0;

  return (
    <div className="leg">
      <div className="leg-head">
        <span className={`leg-tag ${isBuy ? "buy" : "sell"}`}>
          {isBuy ? `BUY USDT · ${leg.fiat}` : `SELL USDT · ${leg.fiat}`}
        </span>
        <span className="leg-count">{leg.passed > 0 ? `${leg.passed} offers` : "none"}</span>
      </div>
      <div className="leg-rate num">
        {best ? fmtRate(best.price) : "–"}
        <small>{isBuy ? `${leg.fiat}/USDT` : `${leg.fiat}/USDT`}</small>
      </div>
      {best ? (
        <>
          <div className="leg-user">
            {best.isFavorite || favorites.includes(best.userNo) ? (
              <span className="star">★</span>
            ) : null}
            <span className="name">{best.nickname}</span>
          </div>
          <div className="leg-meta num">
            {fmtRatePct(best.completionRate, 0)} · {fmtCount(best.monthOrders)} orders
          </div>
        </>
      ) : (
        <div className="leg-meta" style={{ whiteSpace: "normal" }}>
          {noOffers ? "No offer passes your filters" : "No offers found"}
        </div>
      )}
    </div>
  );
}

/* ------------------------------------------------------------ offer rows -- */

function OfferRow({
  offer,
  rank,
  isBest,
  isFavorite,
  onToggleFavorite,
  advertiserLink,
}: {
  offer: Offer;
  rank: number;
  isBest: boolean;
  isFavorite: boolean;
  onToggleFavorite: () => void;
  advertiserLink: boolean;
}) {
  const classes = ["offer", isBest ? "best" : "", isFavorite ? "fav" : ""]
    .filter(Boolean)
    .join(" ");

  const payPreview = offer.payTypes.slice(0, 2).map(prettyPayType).join(", ");
  const morePays = Math.max(0, offer.payTypes.length - 2);

  return (
    <div
      className={classes}
      role={advertiserLink ? "button" : undefined}
      tabIndex={advertiserLink ? 0 : undefined}
      title={advertiserLink ? `Open ${offer.nickname} on Binance P2P` : undefined}
      onClick={advertiserLink ? () => void api.openAdvertiser(offer.userNo) : undefined}
      onKeyDown={
        advertiserLink
          ? (event) => {
              if (event.key === "Enter" || event.key === " ") void api.openAdvertiser(offer.userNo);
            }
          : undefined
      }
    >
      <span className="offer-rank num">{rank}</span>
      <span className="offer-main">
        <span className="offer-name-row">
          <span className="offer-name">{offer.nickname}</span>
          {offer.userType === "merchant" ? (
            <span className="badge merchant">
              {offer.userIdentity === "MASS_MERCHANT" ? "PRO" : "MERCHANT"}
            </span>
          ) : null}
          {offer.suspicious ? (
            <span
              className="badge risk"
              title="This price is far from the rest of the book — likely bait or stale"
            >
              <WarnIcon size={8} />
            </span>
          ) : null}
        </span>
        <span className="offer-sub num">
          <span>
            {fmtAmount(offer.minAmount)}–{fmtAmount(offer.maxAmount)}
          </span>
          <span className="sep">·</span>
          <span>
            {payPreview}
            {morePays > 0 ? ` +${morePays}` : ""}
          </span>
        </span>
      </span>
      <span className="offer-right">
        <span className="offer-price num">{fmtRate(offer.price)}</span>
        <span className="offer-meta num">
          {fmtRatePct(offer.completionRate, 0)} · {fmtAge(offer.activeSecs)} ago
        </span>
      </span>
      <button
        type="button"
        className={`fav-btn${isFavorite ? " on" : ""}`}
        title={isFavorite ? "Remove from favorites" : "Add to favorites"}
        aria-label={isFavorite ? "Remove from favorites" : "Add to favorites"}
        onClick={(event) => {
          event.stopPropagation();
          onToggleFavorite();
        }}
        onKeyDown={(event) => {
          // Do not let Enter/Space bubble to the row (which opens Binance).
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            event.stopPropagation();
          }
        }}
      >
        <StarIcon size={10} />
      </button>
    </div>
  );
}

function OfferList({
  leg,
  favorites,
  onToggleFavorite,
  advertiserLinks,
}: {
  leg: LegView;
  favorites: string[];
  onToggleFavorite: (userNo: string) => void;
  advertiserLinks: boolean;
}) {
  if (leg.error) {
    return <div className="empty-block">{leg.error}</div>;
  }
  if (leg.offers.length === 0) {
    return (
      <div className="empty-block">
        {leg.fetched > 0
          ? `All ${leg.fetched} offers were filtered out. Check completion rate, order count, online window, payment methods, publisher type and the amount band.`
          : `No ${leg.fiat} advertisements right now.`}
      </div>
    );
  }
  return (
    <>
      {leg.offers.slice(0, 8).map((offer, index) => (
        <OfferRow
          key={offer.advNo}
          offer={offer}
          rank={index + 1}
          isBest={offer.advNo === leg.best?.advNo}
          isFavorite={offer.isFavorite || favorites.includes(offer.userNo)}
          onToggleFavorite={() => onToggleFavorite(offer.userNo)}
          advertiserLink={advertiserLinks}
        />
      ))}
    </>
  );
}

/* -------------------------------------------------------------- dashboard -- */

export function Dashboard({
  snapshot,
  settings,
  onOpenSettings,
  onRefresh,
  refreshing,
  onToggleFavorite,
  isMobile = false,
  health,
}: {
  snapshot: Snapshot | null;
  settings: Settings;
  onOpenSettings: () => void;
  onRefresh: () => void;
  refreshing: boolean;
  onToggleFavorite: (side: "buy" | "sell", userNo: string) => void;
  isMobile?: boolean;
  health?: MonitorHealth | null;
}) {
  const [tab, setTab] = useState<"buy" | "sell">("buy");

  const offline = isMobile && health?.state === "offline";
  const stale = (snapshot?.stale ?? false) || offline;
  const alert = (snapshot?.alertActive ?? false) && !stale;
  const rateMet = snapshot?.rateMet ?? false;
  const noSize = rateMet && snapshot?.feasible && !snapshot.feasible.ok;
  const executable = rateMet && snapshot?.feasible.ok === true;
  const waitingFragile = executable && !alert && snapshot?.fragile === true && settings.requireRobust;
  const waitingPeak = executable && !alert && !waitingFragile && snapshot.peakOk === false;
  const hasCosts = settings.costPct > 0 || settings.fixedCostB > 0;
  const rate = snapshot?.jNet ?? snapshot?.j ?? null;

  const statusClass = stale
    ? "status warn"
    : alert
      ? "status active"
      : noSize || waitingFragile || waitingPeak
        ? "status warn"
        : "status";
  const statusText = offline
    ? "Offline"
    : stale
      ? "Stale data"
      : alert
        ? "Alert active"
        : noSize
          ? "Rate met · no size"
          : waitingFragile
            ? "Rate met · fragile"
            : waitingPeak
              ? "Rate met · not a peak"
              : snapshot?.j == null
                ? "No data"
                : "Below threshold";

  // Quote the configured size, but never more than is actually tradable now.
  const wanted = settings.notifyAmount;
  const refSize =
    snapshot?.feasible.ok === true
      ? Math.min(Math.max(wanted, snapshot.feasible.aMin), snapshot.feasible.aMax)
      : wanted;
  // Raised to the smallest ticket = "Minimum"; cut to the largest = "Up to".
  const sizeQuote =
    snapshot?.feasible.ok !== true || Math.abs(refSize - wanted) <= 0.5
      ? "exact"
      : refSize > wanted
        ? "floored"
        : "capped";
  const gain =
    snapshot && !stale && rate != null && snapshot.mid != null
      ? refSize * (rate - snapshot.mid)
      : null;
  const rankText =
    snapshot?.percentile != null
      ? `Top ${Math.max(1, Math.round(100 - snapshot.percentile))}%`
      : snapshot && snapshot.historyHours > 0
        ? `learning · ${Math.floor(snapshot.historyHours)}h`
        : "–";

  const buyLeg = snapshot?.buy;
  const sellLeg = snapshot?.sell;

  return (
    <>
      <div className="header">
        <span className="brand">
          <Logo size={15} />
          CrossRate
        </span>
        <span className="header-spacer" />
        <button type="button" className="icon-btn" title="Refresh now" onClick={onRefresh}>
          <RefreshIcon />
        </button>
        <button
          type="button"
          className="icon-btn"
          title="Settings"
          onClick={onOpenSettings}
        >
          <GearIcon />
        </button>
      </div>

      <div className="hero">
        <div className="hero-top">
          <div>
            <div className="hero-label">
              {settings.fiatA} → {settings.fiatB} · {hasCosts ? "P2P rate after costs" : "P2P rate"}
            </div>
            <div className="hero-value">
              <span
                className={`hero-j num${rate == null ? " none" : ""}`}
                title={hasCosts && snapshot?.j != null ? `Before costs ${fmtRate(snapshot.j)}` : undefined}
              >
                {fmtRate(rate)}
              </span>
              <span className="hero-unit">{settings.fiatB}/{settings.fiatA}</span>
            </div>
          </div>
          <span className={statusClass}>
            <span className="dot" />
            {statusText}
          </span>
        </div>

        <RateGauge
          j={rate}
          threshold={snapshot?.threshold ?? settings.threshold}
          mid={snapshot?.mid ?? null}
        />

        <div className="hero-facts">
          <div className="fact">
            <div className="fact-k">vs mid</div>
            <div className={`fact-v num ${(snapshot?.spreadPct ?? 0) >= 0 ? "green" : "amber"}`}>
              {fmtPct(snapshot?.spreadPct)}
            </div>
          </div>
          <div className="fact">
            <div className="fact-k">{settings.historyDays}-day rank</div>
            <div
              className={`fact-v num${snapshot?.peakOk === false ? "" : snapshot?.percentile != null ? " green" : ""}`}
              title={
                snapshot?.peakRate != null
                  ? `Top ${100 - settings.peakPercentile}% starts at ${fmtRate(snapshot.peakRate)} before costs`
                  : "Ranking starts after a day of history"
              }
            >
              {rankText}
            </div>
          </div>
          <div className="fact">
            <div className="fact-k">Tradable size</div>
            <div className="fact-v num">
              {snapshot?.feasible.ok
                ? `${fmtAmount(snapshot.feasible.aMin)}–${fmtAmount(snapshot.feasible.aMax)} ${settings.fiatA}`
                : "–"}
            </div>
          </div>
        </div>
      </div>

      {offline ? (
        <div className="banner warn">
          <span className="banner-icon">!</span>
          <span>
            <b>Server unreachable.</b>{" "}
            {snapshot
              ? `Showing the last snapshot from ${new Date(snapshot.ts).toLocaleTimeString([], {
                  hour: "2-digit",
                  minute: "2-digit",
                })}.`
              : "No cached snapshot is available yet."}{" "}
            {health?.lastError ? `(${health.lastError})` : ""}
          </span>
        </div>
      ) : null}

      {snapshot?.stale && !offline ? (
        <div className="banner warn">
          <span className="banner-icon">!</span>
          <span>
            <b>Showing the last good reading</b>
            {snapshot.error ? ` — ${snapshot.error}` : ""}. Prices below may be out
            of date.
          </span>
        </div>
      ) : snapshot?.error ? (
        <div className="banner err">
          <span className="banner-icon">!</span>
          <span>{snapshot.error}</span>
        </div>
      ) : null}

      {snapshot?.fragile ? (
        <div className="banner warn">
          <span className="banner-icon">!</span>
          <span>
            <b>Fragile</b> — this rate rests on a single ad. If it disappears, the best
            remaining pair is {fmtRate(snapshot.jSecond)}.
            {settings.requireRobust ? " No alert until it is backed by more than one ad." : ""}
          </span>
        </div>
      ) : null}

      {noSize && snapshot?.feasible.reason ? (
        <div className="banner warn">
          <span className="banner-icon">!</span>
          <span>
            <b>Rate is above your target but not tradable.</b> {snapshot.feasible.reason}
          </span>
        </div>
      ) : null}

      {gain != null && rate != null ? (
        <div className={`banner ${alert ? "green" : gain >= 0 ? "warn" : "err"}`}>
          <span className="banner-icon">{gain >= 0 ? "↗" : "↘"}</span>
          <span>
            <b>
              {sizeQuote === "capped" ? "Up to " : sizeQuote === "floored" ? "Minimum " : ""}
              {fmtGrouped(refSize)} {settings.fiatA}
            </b>{" "}
            buys <b>{fmtGrouped(refSize * rate)} {settings.fiatB}</b>
            {hasCosts ? " after costs" : " at the P2P rate"} —{" "}
            {gain >= 0 ? (
              <>
                <b>+{fmtGrouped(gain)} {settings.fiatB}</b> versus mid-market
                {alert || rateMet ? "." : ", but below your target."}
              </>
            ) : (
              <>
                <b>{fmtGrouped(Math.abs(gain))} {settings.fiatB} less</b> than mid-market
                right now.
              </>
            )}
          </span>
        </div>
      ) : null}

      {buyLeg && sellLeg ? (
        <div className="legs">
          <LegCard leg={buyLeg} favorites={settings.favoriteBuyUsers} />
          <LegCard leg={sellLeg} favorites={settings.favoriteSellUsers} />
        </div>
      ) : null}

      <div className="offers">
        <div className="offers-head">
          <div className="tabs">
            <button
              type="button"
              className={`tab${tab === "buy" ? " active" : ""}`}
              onClick={() => setTab("buy")}
            >
              Buy USDT · {settings.fiatA}
            </button>
            <button
              type="button"
              className={`tab${tab === "sell" ? " active" : ""}`}
              onClick={() => setTab("sell")}
            >
              Sell USDT · {settings.fiatB}
            </button>
          </div>
          <span className="offers-note">
            {tab === "buy"
              ? `${buyLeg?.passed ?? 0} of ${buyLeg?.total ?? 0} ads pass filters`
              : `${sellLeg?.passed ?? 0} of ${sellLeg?.total ?? 0} ads pass filters`}
          </span>
        </div>
        <div className="offer-scroll">
          {tab === "buy" && buyLeg ? (
            <OfferList
              leg={buyLeg}
              favorites={settings.favoriteBuyUsers}
              onToggleFavorite={(userNo) => onToggleFavorite("buy", userNo)}
              advertiserLinks={!isMobile}
            />
          ) : null}
          {tab === "sell" && sellLeg ? (
            <OfferList
              leg={sellLeg}
              favorites={settings.favoriteSellUsers}
              onToggleFavorite={(userNo) => onToggleFavorite("sell", userNo)}
              advertiserLinks={!isMobile}
            />
          ) : null}
          <div className="list-hint">
            {isMobile
              ? `Binance book · ${tab === "buy" ? buyLeg?.passed ?? 0 : sellLeg?.passed ?? 0} of ${tab === "buy" ? buyLeg?.total ?? 0 : sellLeg?.total ?? 0} ads pass your filters · app refreshes every 5s`
              : `Binance book · ${tab === "buy" ? buyLeg?.passed ?? 0 : sellLeg?.passed ?? 0} of ${tab === "buy" ? buyLeg?.total ?? 0 : sellLeg?.total ?? 0} ads pass your filters · tap an offer to open it on Binance`}
          </div>
        </div>
      </div>

      <div className="footer">
        <span
          className={`live-dot${offline || snapshot?.error ? " err" : snapshot?.j != null ? "" : " off"}`}
          title={
            offline
              ? "Server unreachable"
              : snapshot?.error
                ? "Polling error"
                : isMobile
                  ? `Monitor ${health?.state ?? "waiting"}`
                  : "Live"
          }
        />
        <span>
          {snapshot
            ? `updated ${fmtAge((Date.now() - snapshot.ts) / 1000)} ago`
            : isMobile && health
              ? `monitor ${health.state}`
              : "starting…"}
        </span>
        <span className="spacer" />
        <span>{refreshing ? "refreshing…" : `every ${snapshot?.refreshSecs ?? settings.refreshSecs}s`}</span>
      </div>
    </>
  );
}
