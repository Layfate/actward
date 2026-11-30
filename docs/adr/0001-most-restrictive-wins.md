# 1. When several rules match, the most restrictive decision wins

Status: accepted

## Context

A call can match several rules: a user rule that allows a server's read tools, a project rule that asks before anything touching `.env`, a credential rule that denies `~/.ssh`. Policies come from two files (user and project) plus remembered grants, so the "order" of rules is partly an accident of how files are merged.

Firewalls usually use "first match wins". That makes rule order part of the security model: an `allow` placed above a `deny` silently disables it, and nobody notices until the wrong call goes through.

## Decision

Collect every matching rule and take the most restrictive decision: `deny` > `ask` > `allow`. If nothing matches, `settings.default` applies. The result records all rule ids that fired and which one decided.

Grants from "approve and remember" are `allow` rules too, so they can never override a `deny`. They only skip an `ask`.

## Consequences

- Rule order never matters, and merging user and project files is plain concatenation.
- A broad `deny` cannot be punched through with a narrow `allow`. To allow a call that a `deny` rule matches, narrow the `deny` rule itself. This is less flexible, but you can see why a call was blocked by reading one rule.
- `policy check` and the dashboard show every matching rule, which makes surprises easy to debug.
