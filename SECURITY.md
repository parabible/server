# Reporting security issues

Please report suspected security problems privately. In this repository’s
**Security** tab, choose **Report a vulnerability** if available. You can
also email [james@parabible.com](mailto:james@parabible.com) with
“Parabible server security” in the subject.

Include the affected commit or image version, what happened, the impact and
a minimal example using local or sample data. Remove secrets, private logs
and real user data. Please keep reports out of public issues and pull requests
while we investigate. Test only on systems you are authorized to test.

The current development branch is the target for fixes. Please include
the commit you run so we can tell whether it is affected.

## Operating a copy

- Use trusted, verified artifacts on a read-only mount. Stop the process
  before replacing memory-mapped files.
- Put public deployments behind a proxy that sets trusted forwarding
  headers and limits requests. The API permits cross-origin reads.
- Store the optional analytics database and request logs outside public
  directories. See [PRIVACY.md](PRIVACY.md) for what they can contain.
