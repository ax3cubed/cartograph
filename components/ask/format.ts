import { fmtDate } from "@/lib/date";

export const fmtDay = (ms: number) => fmtDate(ms, "dmy");
export const isoDay = (ms: number) => new Date(ms).toISOString().slice(0, 10);
