import Link from "next/link";
import { Scale, ArrowLeft } from "lucide-react";

export const metadata = {
  title: "Privacy Policy — CourtWatch JA",
  description:
    "How CourtWatch JA, Jamaica's free court case tracker, collects and uses your personal data. We never sell your information.",
  alternates: { canonical: "https://courtwatchjamaica.com/privacy" },
};

export default function PrivacyPage() {
  return (
    <div className="relative min-h-screen bg-[#080810] text-white">
      <div className="dark" aria-hidden="true"><div className="glass-backdrop" /></div>
      {/* Header */}
      <header className="sticky top-0 z-30 px-4 pt-3">
        <div className="max-w-3xl mx-auto flex items-center justify-between rounded-full border border-white/10 bg-[#0e0e1a]/60 backdrop-blur-xl backdrop-saturate-150 shadow-[inset_0_1px_0_rgba(255,255,255,0.1),0_10px_40px_rgba(0,0,0,0.35)] pl-5 pr-2 py-2">
          <Link href="/" className="flex items-center gap-2">
            <Scale className="h-5 w-5 text-[#009B3A]" />
            <span className="text-sm font-semibold">CourtWatch JA</span>
          </Link>
          <Link
            href="/"
            className="flex items-center gap-1.5 rounded-full px-3.5 py-2 text-[13px] text-white/55 hover:text-white hover:bg-white/[0.06] transition-colors"
          >
            <ArrowLeft className="h-3.5 w-3.5" />
            Back
          </Link>
        </div>
      </header>

      <main className="relative z-10 max-w-3xl mx-auto px-6 py-14">
        <div className="mb-10">
          <h1 className="text-3xl sm:text-4xl font-extrabold tracking-[-0.04em]">Privacy Policy</h1>
          <p className="mt-3 text-sm text-white/70">Last updated: January 1, 2027</p>
        </div>

        <div className="prose prose-sm max-w-none rounded-[28px] border border-white/10 bg-white/[0.035] backdrop-blur-xl shadow-[inset_0_1px_0_rgba(255,255,255,0.08)] p-6 sm:p-10 space-y-8 text-white/65 leading-relaxed">

          <section>
            <h2 className="text-lg font-bold tracking-[-0.02em] text-white mb-3">What We Collect</h2>
            <p>
              CourtWatch JA collects only the information necessary to provide
              the service:
            </p>
            <ul className="mt-3 space-y-2 list-disc list-inside text-white/55">
              <li>
                <strong className="text-white/80">Email address</strong>  used
                to create your account and send you court notifications.
              </li>
              <li>
                <strong className="text-white/80">Display name</strong>
                optional, shown on your dashboard.
              </li>
              <li>
                <strong className="text-white/80">Tracked case numbers</strong>{" "}
                 the case numbers you choose to follow, stored so we can alert
                you when they appear in court lists or new judgments.
              </li>
              <li>
                <strong className="text-white/80">Notification preferences</strong>{" "}
                 your settings for when and how you want to be notified.
              </li>
            </ul>
          </section>

          <section>
            <h2 className="text-lg font-bold tracking-[-0.02em] text-white mb-3">How We Use Your Data</h2>
            <p>
              We use your data solely to operate and improve CourtWatch JA:
            </p>
            <ul className="mt-3 space-y-2 list-disc list-inside text-white/55">
              <li>Sending email alerts when your tracked cases are listed or new judgments are published.</li>
              <li>Personalising your dashboard with your name and tracked cases.</li>
              <li>Diagnosing technical issues and improving performance.</li>
            </ul>
          </section>

          <section>
            <h2 className="text-lg font-bold tracking-[-0.02em] text-white mb-3">We Never Sell Your Data</h2>
            <p>
              CourtWatch JA does not sell, rent, or share your personal
              information with third parties for their marketing purposes.
              Your email address will never be used for advertising. We do use
              a Google Ads tag, described under Third-Party Services below.
            </p>
          </section>

          <section>
            <h2 className="text-lg font-bold tracking-[-0.02em] text-white mb-3">Data Storage & Security</h2>
            <p>
              Your data is stored in a secured PostgreSQL database. Passwords
              are hashed using bcrypt and are never stored in plain text.
              Signing out removes your session from that browser. Sessions
              expire after 7 days, and changing your password or email address
              ends all of them.
            </p>
          </section>

          <section>
            <h2 className="text-lg font-bold tracking-[-0.02em] text-white mb-3">Third-Party Services</h2>
            <p>We use the following third party services:</p>
            <ul className="mt-3 space-y-2 list-disc list-inside text-white/55">
              <li>
                <strong className="text-white/80">Resend</strong> —
                for sending emails. Your email address and the content of the
                email are sent to Resend when we email you, for example to
                verify your account or alert you about a case.
              </li>
              <li>
                <strong className="text-white/80">Google Ads</strong> —
                to measure whether our ads bring people to the site. Its tag
                loads on every page, can set cookies, and tells Google the page
                address, your IP address and your browser type. Our code does
                not send it your name or email address.
              </li>
              <li>
                <strong className="text-white/80">Google OAuth</strong> —
                optional sign in method. We only receive your email and public
                profile when you choose to sign in with Google.
              </li>
            </ul>
          </section>

          <section>
            <h2 className="text-lg font-bold tracking-[-0.02em] text-white mb-3">Your Rights</h2>
            <p>
              You may request deletion of your account and all associated data
              at any time by contacting us at{" "}
              <a
                href="mailto:courtwatchjamaica@protonmail.com"
                className="text-[#009B3A] hover:underline"
              >
                courtwatchjamaica@protonmail.com
              </a>
              .
            </p>
          </section>

          <section id="corrections">
            <h2 className="text-lg font-bold tracking-[-0.02em] text-white mb-3">Request a Correction or Removal</h2>
            <p>
              If a court listing or record on CourtWatch JA names you and is
              wrong, out of date, or you want us to consider hiding it, email{" "}
              <a
                href="mailto:courtwatchjamaica@protonmail.com?subject=Correction%20or%20removal%20request"
                className="text-[#009B3A] hover:underline"
              >
                courtwatchjamaica@protonmail.com
              </a>
              . You do not need an account. Please include:
            </p>
            <ul className="mt-3 space-y-2 list-disc list-inside text-white/55">
              <li>A link to the page, or the name, court and date shown.</li>
              <li>What is wrong, or why you want it removed.</li>
              <li>Any court document that supports your request, if you have one.</li>
            </ul>
            <p className="mt-3">
              We can correct or hide what appears on CourtWatch JA. We cannot
              change the court&apos;s own records or website.
            </p>
          </section>

          <section>
            <h2 className="text-lg font-bold tracking-[-0.02em] text-white mb-3">Contact</h2>
            <p>
              Questions about this policy? Email{" "}
              <a
                href="mailto:courtwatchjamaica@protonmail.com"
                className="text-[#009B3A] hover:underline"
              >
                courtwatchjamaica@protonmail.com
              </a>
              .
            </p>
          </section>
        </div>
      </main>

      <footer className="border-t border-white/10 py-8 px-6">
        <div className="max-w-3xl mx-auto flex flex-wrap items-center gap-4 text-xs text-white/60">
          <span>© 2026 CourtWatch JA</span>
          <Link href="/terms" className="hover:text-white/55 transition-colors">Terms of Service</Link>
          <Link href="/about" className="hover:text-white/55 transition-colors">About</Link>
        </div>
      </footer>
    </div>
  );
}
