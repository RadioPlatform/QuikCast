# Security policy

## Supported versions

Security fixes go into the latest release. Please update to it before reporting
a problem, and say which version you tested (`quikcast --version`).

## Reporting a vulnerability

Please report vulnerabilities privately, not in a public issue or discussion.

Use GitHub's private reporting: open the repository's **Security** tab and choose
**Report a vulnerability**. Include:

- the Quikcast version and how you run it (binary, Docker, behind a proxy)
- the smallest configuration that shows the problem
- what you did, what you expected and what happened
- the impact you think it has, such as authentication bypass, crashing a server
  from the network, or reading data you should not

Do not include real station credentials, listener data or other people's
information in a report.

## What to expect

We will acknowledge your report, look into it and tell you what we decide. If it
is a real vulnerability we will fix it in a release and credit you in the
changelog unless you would rather stay anonymous.

## Scope

In scope: the `quikcast` server and the embedded operator console, the management
and HLS ingest APIs, and the install scripts in this repository.

Out of scope: problems that need an attacker who already holds your source,
console or management credentials, reports that only affect a server you
configured to listen on a public address without the protections the
[production checklist](docs/guide/production.md) describes, and denial of service
by overwhelming a link or host with raw traffic.
