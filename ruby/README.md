# flagd-evaluator Ruby bindings

Native Ruby bindings for flagd-evaluator, built with [magnus](https://github.com/matsadler/magnus). They
follow the [wrapper API contract](../ARCHITECTURE.md#wrapper-api-contract) and do what the
[Python bindings](../python/README.md) do. Not published as a gem yet: [build it](#build-and-test).

```ruby
require "flagd_evaluator"

evaluator = FlagdEvaluator::FlagEvaluator.new # permissive: true accepts schema errors
update = evaluator.update_state(File.read("flags.json")) # JSON or YAML
warn update[:error] unless update[:success]

evaluator.evaluate_boolean("my-flag", { "targetingKey" => "user-1" }, false)
# => {value: true, variant: "on", reason: "TARGETING_MATCH", error_code: nil, error_message: nil, flag_metadata: {}}
```

## API

| Method | Returns |
|---|---|
| `update_state(config)` | `{success:, error:, changed_flags:}`. A rejected configuration does not raise: the current one keeps serving |
| `evaluate(key, context)` | The result, its value the raw JSON value (`nil` when there is none) |
| `evaluate_all(context)` | The result of every flag, by flag key |
| `evaluate_{boolean,string,number,integer,float,object}(key, context, default)` | The result, its value checked against the type. `default`, as given, is the value on an error or when there is none |
| `flag_set_metadata` | A copy of the flag-set metadata, without `$`-prefixed keys |
| `close` | `nil`. Every later call except `close` raises `RuntimeError` |
| `FlagdEvaluator.evaluate_targeting(rule, context)` | `{success:, result:, error:}` of a JSON Logic rule with the flagd operators |

- **Errors are results**, not exceptions: `reason` is `"ERROR"` and `error_code` is set. Only misuse raises: an
  argument of the wrong class (`TypeError`), an unknown option, or a call after `close`.
- **Types:** `evaluate_integer` accepts numbers with an integral value in the 64-bit range (`2.0` is `2`),
  `evaluate_float` any number as a Float, `evaluate_number` any number as it is in the configuration, and
  `evaluate_object` only a JSON object. Anything else is `TYPE_MISMATCH`.
- **Context:** keys are Strings or Symbols (the String wins when both are there). Values are `nil`, booleans,
  Strings, Integers in `[-2^63, 2^64)`, finite Floats, Arrays and Hashes, at most 128 levels deep. Anything else,
  Symbol values and `Time` included, is `INVALID_CONTEXT`, but only under a key that the flag's rule
  reads (under any key when the rule computes a variable's name).
  The targeting key is `targetingKey`.
- **Threads:** an evaluator can be shared between threads. It holds the GVL during a call.

## Build and test

Requires Ruby 3.2+, the Rust toolchain in `rust-toolchain.toml` and libclang.

```bash
git submodule update --init testbed # for the full golden results
cd ruby
bundle install
bundle exec rake                    # compiles the extension and runs the tests; also: just test-ruby
bundle exec rake gem                # builds pkg/openfeature-flagd-evaluator.gem
gem install pkg/openfeature-flagd-evaluator.gem
```

The gem holds the compiled extension, so it installs without Rust, but only on the platform and the
Ruby minor version (such as 3.4) it was built with.
