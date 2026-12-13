# Find a command offline

Press **F4**, type `ask` and press Enter. Try `list hidden files`. Choose `ls -la` to place it at the prompt. Press Enter to run it, or Ctrl-_ to restore your draft.

After a failure, leave the question empty. zdeck looks for an explanation in the last 24 filtered lines of the most recent eligible failure here. For example, if a server reports `EADDRINUSE`, the assistant can suggest a way to see which process owns the port.

You can also ask from any shell. This prints suggestions and leaves execution to you.

```sh
zdeck ask "Which files have I changed?"
zdeck ask "How do I check disk usage?"
```

## What it knows

The assistant matches questions to a fixed catalog. It covers over 70 tasks, including Git, file searches, archives, processes, ports, Docker and common language tools. It recognizes 34 error categories, from missing commands to Git conflicts and compiler errors.

It can misunderstand a question or suggest a tool you don’t have. It can also decline a weak match. Try including the tool name, such as `git`, and the result you want, such as `list branches`.

## What stays private

The assistant runs inside zdeck without a network connection, a subprocess or a model download. It never uses saved history. Questions typed in the picker stay out of shell history. When you use `zdeck ask` from a shell, that shell can record the command as usual.

The catalog supplies both the command and its explanation. zdeck never copies paths, hostnames, arguments or other text from your question or a log into a suggested command. Some commands can change files or Git state. Read the command before running it.

## How matching works

The Rust functions `suggest` and `explain` live in [the assistant module](../crates/zdeck-core/src/assistant.rs). An exact catalog question takes precedence. For other inputs, zdeck trains a small classifier from bundled examples on first use and reuses it for the rest of the session.

The classifier combines a multinomial naive Bayes score with TF-IDF similarity to example phrases. It considers short word sequences and character fragments to tolerate minor typos. It rejects weak matches and screens for common destructive requests. The classifier uses up to 2 KiB of a question or 32 KiB of error text.

Run `cargo test -p zdeck-core --test assistant` to check paraphrases, unrelated questions, risky requests, error messages and large inputs.
