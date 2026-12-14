/// <reference types="vite/client" />
declare const __BUILD_COMMIT__: string;

declare const __SUPPORT_ADDRESSES__: readonly {
  asset: "USDT" | "LTC" | "SOL" | "GRAM";
  network: "ton" | "tron" | "ethereum" | "litecoin" | "solana";
  label: string;
  address: string;
  minimum: string;
}[];
