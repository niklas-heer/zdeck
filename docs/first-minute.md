# Can someone fix their first failing test?

Run `scripts/first-minute.sh` from the checkout with Bash or Zsh, Make and a terminal editor installed. To use a local build, pass `./target/release/zdeck`. The script starts zdeck with a temporary home and a tiny shop project. It removes both on exit. This is a real shell with your account’s permissions. It records no input.

## For the observer

Give the participant the keyboard. Ask them to find the failing test, fix the total and verify it. Let them choose whether to practice or skip setup. Start the timer when the first project prompt appears.

Record how long they take to find the test, see what it runs and reach the source line. Note the first place they pause or ask for help. After the fix, ask what changed between runs. Keep notes anonymous and leave out command text and screen captures.

Our target is for four of five first-time users to reach the failing line within one minute without coaching. Count setup time separately. Repeat with their usual terminal and shell configuration before drawing conclusions about daily use. Ask which shortcuts they miss and when they would switch back.

## Reference path

1. Open F3, choose `make test`, inspect its preview and run it.
2. Open F4 and choose Problems. Review the editor command and open the file.
3. Remove the extra `+ 1` from the sum. Save the file and exit the editor.
4. Press Alt-R, then Enter. Look for `Receipt total correct`.
5. Press F4 and choose Compare. Exit the shell with Ctrl-D.

## Follow up after a week

Ask participants who want to try zdeck in their usual shell to run `zdeck daily preview` first. They can launch it manually instead. Show them how to [pause or disable automatic startup](daily.md) before they start.

Ask each person to keep a short local note for seven days. For each day, mark whether they used zdeck, whether they had to switch back and which task prompted the switch. Omit command text, paths, output and personal details. No history or telemetry setting needs to change.

At the end, record how many people used zdeck on their last working day, how many would keep it and which compatibility problem came up most often. Report how many completed the week. Keep the first-minute times separate from the daily-use answers.
