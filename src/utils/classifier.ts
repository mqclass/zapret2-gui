import { StrategyProbeResult } from "../types";

/** Classifier requests never need a page path, credentials or query string.
 * Rust still validates the host, port and resolved addresses before probing. */
export function classifierOrigin(input: string): { target: string; host: string } | null {
  const value = input.trim();
  try {
    const url = new URL(/^[a-z][a-z0-9+.-]*:\/\//i.test(value) ? value : `https://${value}`);
    if (url.protocol !== "https:" || !url.hostname) return null;
    return { target: value === "cloudflare" ? value : url.origin, host: url.host };
  } catch {
    return null;
  }
}

/**
 * The only evidence the gate reads: whether the engine really ran and
 * the probe completed without an error. Both full probe results and
 * phase-1 screen results carry it, so the gate accepts either: on a
 * total screen failure (phase 2 skipped) the screened evidence is what
 * makes the failure honest and classifiable.
 */
export interface ClassifierEvidence {
  engine_running: boolean;
  error: string | null;
}

/**
 * Gate for offering the block classifier after a failed auto-tune
 * (design §5.2). The hint is shown only when the failure is the honest
 * kind — every candidate was measured and scored zero — and never when
 * the probes themselves did not happen (engine never started, commands
 * failed): in that case there is nothing to classify, and the existing
 * results table with its errors stays as-is.
 *
 * Pure function over the front-end mirror of the probe results, so the
 * cases are checkable on fixtures:
 * - a winner exists            -> false (the hint lives in the no-winner branch anyway)
 * - empty results               -> false
 * - every result has an error
 *   or engine_running == false  -> false
 * - at least one result with
 *   engine_running && !error    -> true
 */
export function shouldOfferClassifier(
  results: ClassifierEvidence[] | null | undefined,
  winner: StrategyProbeResult | null | undefined,
): boolean {
  if (winner) return false;
  if (!results || results.length === 0) return false;
  return results.some((r) => r.engine_running === true && r.error == null);
}
