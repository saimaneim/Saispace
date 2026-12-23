# Script for the README GIF, for VHS (https://github.com/charmbracelet/vhs).
#
#   cargo build --release -p saispace-cli
#   PATH="$PWD/target/release:$PATH" vhs assets/demo.tape
#
# It types a real command and records what the program prints. Do not edit the
# result: if the output changes, record it again.

Output assets/demo.gif
Require sai

Set Shell "bash"
Set FontSize 20
Set Width 1080
Set Height 720
Set Padding 20
Set TypingSpeed 60ms

Type "sai demo"
Sleep 500ms
Enter
# The program itself pauses between steps when it writes to a terminal.
Wait+Screen@30s /Try it with your agents/
Sleep 7s
