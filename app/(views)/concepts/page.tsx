import type { Metadata } from "next";
import Concepts from "@/components/views/Concepts";

export const metadata: Metadata = { title: "Concepts · Cartoline" };

export default function Page() {
  return <Concepts />;
}
