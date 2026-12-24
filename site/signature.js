/* The console signature every project by Saikat Roy carries: the name, the sleepy sloth, a line about this
   project, and where to find him. Open the browser's developer tools (F12) to see it. */
(function () {
  if (!window.console || !console.log) return;
  var name = String.raw` ___    _    ___  _  __   _    _____    ___   ___  __   __
/ __|  /_\  |_ _|| |/ /  /_\  |_   _|  | _ \ / _ \ \ \ / /
\__ \ / _ \  | | | ' <  / _ \   | |    |   /| (_) | \ V /
|___//_/ \_\|___||_|\_\/_/ \_\  |_|    |_|_\ \___/   |_|   `;
  var sloth = String.raw`
  ~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~
     \\\    ||                ||    ///
       \\\  ||                ||  ///
          .-''--------------''-.
         /     .--.    .--.     \
        |     ( -- )  ( -- )     |        z
        |      '--'    '--'      |      z
         \          __          /     z
          '.       \__/       .'
            '-..__________..-'
`;
  var accent = "color:#a8c862;font-weight:bold", text = "color:#9aa08f";
  console.log("%c" + name, accent + ";font-family:monospace;line-height:1.1");
  console.log("%c" + sloth, "color:#a8c862;font-family:monospace;line-height:1.15");
  console.log(
    "%cHey, you opened the console. Respect. 🦥\n\n" +
    "%cTidyfold found 4 copies of the same meme on the sloth's laptop.\n" +
    "It moved 3 to the Trash. The sloth pressed Undo. Sentimental value.\n\n" +
    "Made by Saikat Roy → %chttps://saikatroy.netlify.app/\n" +
    "%cLike your files tidy? Buy me a coffee ☕ → %chttps://buymeacoffee.com/njmsaikat",
    accent + ";font-size:14px", text, accent, text, accent
  );
})();
