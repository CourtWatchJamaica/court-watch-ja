import type { Metadata } from "next";
import ParishCourtUnavailable from "@/components/ParishCourtUnavailable";
import { PARISH_COURT_ENABLED } from "@/lib/features";

// Never indexed, on or off: these pages are about named people.
export const metadata: Metadata = {
  robots: { index: false, follow: false },
};

export default function ParishCourtLayout({
  children,
}: {
  children: React.ReactNode;
}) {
  return PARISH_COURT_ENABLED ? children : <ParishCourtUnavailable />;
}
