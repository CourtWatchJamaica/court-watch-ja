import Link from "next/link";
import { ArrowLeft } from "lucide-react";

/** Shown on old Parish Court links while the listings are switched off. */
export default function ParishCourtUnavailable() {
  return (
    <div className="relative min-h-screen bg-background">
      <div className="glass-backdrop" aria-hidden="true" />
      <main className="relative z-10 mx-auto flex min-h-screen max-w-xl items-center px-4 py-12">
        <div className="w-full rounded-3xl solid-panel p-8 text-center">
          <h1 className="text-2xl font-extrabold tracking-[-0.03em] text-foreground">
            Parish Court listings are currently unavailable
          </h1>
          <p className="mt-3 text-sm leading-relaxed text-muted-foreground">
            Supreme Court and Court of Appeal judgments and court lists are not
            affected.
          </p>
          <Link
            href="/"
            className="mt-6 inline-flex min-h-[44px] items-center gap-2 rounded-full glass-panel px-5 text-[13px] font-semibold text-foreground/70 transition-colors hover:text-foreground"
          >
            <ArrowLeft className="h-4 w-4" />
            Back to CourtWatch JA
          </Link>
        </div>
      </main>
    </div>
  );
}
