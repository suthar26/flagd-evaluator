# flagd-evaluator Ruby bindings (prototype)

Native Ruby bindings for flagd-evaluator, built with [magnus](https://github.com/matsadler/magnus).

```ruby
require_relative "lib/flagd_evaluator"

evaluator = FlagdEvaluator::FlagEvaluator.new
evaluator.update_state(File.read("flags.json")) # => {success:, error:, changed_flags:}
evaluator.evaluate("my-flag", { "targetingKey" => "user-1" }, false)
# => {value:, variant:, reason:, error_code:, error_message:, flag_metadata:}
```

Context keys may be Strings or Symbols; when a key is present as both, the result is not defined.

## Build and test

Requires Ruby 3.2+, the Rust toolchain in `rust-toolchain.toml` and libclang.

```bash
cd ruby
bundle install
bundle exec rake   # compiles the extension and runs the tests
```

## Not implemented yet

- The typed methods and coercion rule of the
  [wrapper API contract](../ARCHITECTURE.md#wrapper-api-contract): `evaluate` does not check the value's type
- `close` and flag-set metadata
- A gemspec, prebuilt gems and CI
