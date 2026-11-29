# ADR 012 — The Library lives on GitHub; sharing is opt-in per item under CC BY 4.0

- **Status:** Accepted
- **Date:** 2026-11-29
- **Deciders:** Maintainer

## Context

Photographers should be able to share their Looks and Profiles, so new users quickly find
styles to start from. That needs a central place, and the project pays for nothing. Many
photographers have **bought** presets installed that they may not pass on, so a blanket
"share everything" at start would publish other people's work. Options for the place: GitHub,
Hugging Face for models plus GitHub for presets, or an own platform with accounts (hosting,
privacy policy, costs).

## Decision

1. Shared items travel as **Exchange files** (one Look or Profile, author, licence,
   checksum). The format comes with the first release (export / import); the Library comes
   in a later phase.
2. The **Library is a public GitHub repository** with an index the app and the website read.
   Sharing is a pull request; moderation is review before merge. Downloading needs no account.
3. Photographers without a GitHub account share through an **upload relay** (a Cloudflare
   Worker in the free tier, Turnstile against spam) that opens the pull request under a bot
   account. No account, no e-mail, no stored personal data; such items can only be changed or
   removed on request.
4. Consent is **per item**: at first start the app only asks whether the photographer wants
   to take part; each Look or Profile is shared explicitly, with the confirmation "this is my
   own work". Profiles hold features and Slider values, no photos, but come from client
   photos, so they need the same explicit opt-in.
5. Everything in the Library is licensed **CC BY 4.0**: free to use, also commercially, with
   the author's name (or pseudonym) shown.

## Consequences / trade-offs

- Positive: free, open, versioned; pull-request review is the right gate against shared
  third-party presets.
- Negative / risks: sharing via GitHub puts off photographers without an account (hence the
  relay); the licence of a shared item cannot be taken back once others use it; review work
  grows with the Library.
