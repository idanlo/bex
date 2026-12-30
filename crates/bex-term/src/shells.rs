//! The shells there are, and how each is started so that it tells Bex its folder and where its prompts are.

use bex_core::path::LocalPath;

use crate::{
    keys::{self, Mods},
    screen::Modes,
};

/// What kind of shell it is. Decides how it is started and how paths are written for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellKind {
    /// PowerShell 7 or Windows PowerShell.
    PowerShell,
    /// `cmd.exe`.
    Cmd,
    /// A Linux distribution, by name.
    Wsl(String),
    /// The bash of Git for Windows.
    GitBash,
    /// Anything else. It gets no help from Bex.
    Other,
}

/// A shell that a terminal can run. Shown in the "new tab" menu and in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shell {
    /// Stays the same between starts, for settings: `pwsh`, `powershell`, `cmd`, `git-bash`, `wsl:Ubuntu`.
    pub id: String,
    /// What people read: "PowerShell", "Windows PowerShell", "Command Prompt", "Git Bash", "Ubuntu".
    pub name: String,
    /// What it is.
    pub kind: ShellKind,
    program: String,
    /// Arguments of a shell that the person defined, as they wrote them.
    arguments: Option<String>,
}

/// What to start.
#[derive(Clone, Debug)]
pub struct Launch {
    /// The shell.
    pub shell: Shell,
    /// The folder to start in. `None`, or one that can't be used: the person's home folder.
    pub folder: Option<LocalPath>,
    /// Run this and end, instead of waiting for commands. For tests and tools.
    pub command: Option<String>,
    /// More environment variables. `None` as a value removes one.
    pub environment: Vec<(String, Option<String>)>,
}

impl Launch {
    /// An interactive shell in a folder.
    pub fn new(shell: Shell, folder: Option<LocalPath>) -> Self {
        Self {
            shell,
            folder,
            command: None,
            environment: Vec::new(),
        }
    }
}

/// One argument of a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Argument {
    /// The program should see exactly this.
    Exact(String),
    /// Already as it has to be on a Windows command line.
    #[cfg_attr(not(windows), allow(dead_code))]
    Written(String),
}

/// Ready to be started: how depends on the shell and the folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Start {
    pub program: String,
    pub arguments: Vec<Argument>,
    /// `None`: the home folder.
    pub folder: Option<LocalPath>,
    pub environment: Vec<(String, Option<String>)>,
    /// Put the marks of [`cmd_prompt`] around the PROMPT that the environment has.
    pub marks_prompt: bool,
    /// What the prompts say so that they can be told from anything else that is shown.
    pub secret: String,
    /// The folder on a share that the shell gets a drive letter for, and says the letter.
    pub lends_drive: Option<LocalPath>,
}

impl Shell {
    pub(crate) fn new(id: &str, name: &str, kind: ShellKind, program: String) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind,
            program,
            arguments: None,
        }
    }

    /// A shell the person defines: a name, and a command line such as `"C:\Program Files\Git\bin\bash.exe" -l -i`.
    ///
    /// Shells that Bex knows get its help all the same if the command line has no arguments.
    pub fn custom(name: &str, command_line: &str) -> Self {
        let line = command_line.trim();
        let (program, arguments) = match line.strip_prefix('"') {
            Some(rest) => rest.split_once('"').unwrap_or((rest, "")),
            None => line.split_once(char::is_whitespace).unwrap_or((line, "")),
        };
        let file = program.rsplit(['\\', '/']).next().unwrap_or(program);
        let kind = match file.to_ascii_lowercase().trim_end_matches(".exe") {
            "pwsh" | "powershell" => ShellKind::PowerShell,
            "cmd" => ShellKind::Cmd,
            "bash" if is_of_git(program) => ShellKind::GitBash,
            _ => ShellKind::Other,
        };
        let arguments = arguments.trim();
        Self {
            arguments: (!arguments.is_empty()).then(|| arguments.to_owned()),
            ..Self::new(&format!("custom:{name}"), name, kind, program.to_owned())
        }
    }

    /// The program's file name, for "Bex couldn't start pwsh.exe".
    pub fn program_name(&self) -> &str {
        self.program
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&self.program)
    }

    /// Paths as this shell wants them typed, with a space between. For files dropped on the terminal.
    pub fn quote(&self, paths: &[LocalPath]) -> String {
        let quoted: Vec<String> = paths.iter().map(|path| self.quote_one(path)).collect();
        quoted.join(" ")
    }

    fn quote_one(&self, path: &LocalPath) -> String {
        let text = path.display();
        match self.kind {
            // Nothing is special between single quotes. PowerShell takes the curly ones for quotes too.
            ShellKind::PowerShell => {
                let doubled = |char: char| match char {
                    '\'' | '‘' | '’' | '‚' | '‛' => format!("{char}{char}"),
                    char => char.to_string(),
                };
                format!("'{}'", text.chars().map(doubled).collect::<String>())
            }
            ShellKind::Wsl(_) => {
                let text = match (path.drive_letter(), text.get(2..)) {
                    (Some(drive), Some(rest)) => {
                        format!(
                            "/mnt/{}{}",
                            drive.to_ascii_lowercase(),
                            rest.replace('\\', "/")
                        )
                    }
                    _ => text.replace('\\', "/"),
                };
                format!("'{}'", text.replace('\'', r"'\''"))
            }
            // The way it writes folders itself. Programs of Windows get such a path as one of Windows'.
            ShellKind::GitBash => {
                let text = match (path.drive_letter(), text.get(2..)) {
                    (Some(drive), Some(rest)) => {
                        format!("/{}{rest}", drive.to_ascii_lowercase())
                    }
                    _ => text.into_owned(),
                };
                format!("'{}'", text.replace('\\', "/").replace('\'', r"'\''"))
            }
            ShellKind::Cmd | ShellKind::Other => format!("\"{text}\""),
        }
    }

    /// A folder as the shell reported it. `None` if it isn't one on this computer or on a share.
    pub(crate) fn folder(&self, reported: &str) -> Option<LocalPath> {
        let distribution = match &self.kind {
            ShellKind::Wsl(distribution) => distribution,
            ShellKind::GitBash => return folder_of_git(reported),
            _ => return LocalPath::parse(reported),
        };
        if !reported.starts_with('/') {
            return LocalPath::parse(reported);
        }
        if let Some(rest) = reported.strip_prefix("/mnt/")
            && let Some(drive) = rest.chars().next().filter(char::is_ascii_alphabetic)
            && matches!(rest.as_bytes().get(1), None | Some(b'/'))
        {
            return LocalPath::parse(&format!("{drive}:\\{}", rest.get(2..).unwrap_or_default()));
        }
        LocalPath::parse(&format!(r"\\wsl.localhost\{distribution}{reported}"))
    }

    /// The folder in a window title that Git Bash's prompt sets: `MINGW64:/c/Users/me`.
    ///
    /// For somebody whose `.bashrc` replaces `PROMPT_COMMAND`, and with it what Bex has put there.
    pub(crate) fn folder_in_title(&self, title: &str) -> Option<LocalPath> {
        if self.kind != ShellKind::GitBash {
            return None;
        }
        let (system, folder) = title.split_once(':')?;
        let is_system = |char: char| char.is_ascii_uppercase() || char.is_ascii_digit();
        let is_prompt = !system.is_empty() && system.chars().all(is_system);
        (is_prompt && folder.starts_with('/')).then(|| folder_of_git(folder))?
    }

    /// The keys that empty the screen and leave the prompt, for a shell that waits at one.
    pub(crate) fn clear_keys(&self, modes: Modes) -> Option<Vec<u8>> {
        match self.kind {
            ShellKind::PowerShell | ShellKind::Wsl(_) | ShellKind::GitBash => Some(b"\x0c".into()),
            // Escape first: what is on the line would become a part of the command. It has to come as a key event,
            // because ESC and a letter are Alt and that letter.
            ShellKind::Cmd if modes.contains(Modes::WINDOWS_KEYS) => {
                let mut keys = keys::encode("escape", Mods::default(), modes)?;
                keys.extend(b"cls\r");
                Some(keys)
            }
            // The console of Windows 10 doesn't take key events. End and Ctrl+Home empty the line there, and unlike an
            // ESC they are whole sequences: `cls` can follow at once.
            ShellKind::Cmd => Some(b"\x1b[F\x1b[1;5Hcls\r".into()),
            ShellKind::Other => None,
        }
    }
}

/// Whether a `bash.exe` is the one of Git for Windows, by its path: this is asked where nobody may look at the disk.
/// `System32\bash.exe` starts Linux, and those of Cygwin and MSYS2 call drives by other names or lack `pwd -W`.
fn is_of_git(program: &str) -> bool {
    let folders: Vec<_> = program.split(['\\', '/']).rev().skip(1).collect();
    let is_bin = |folder: &&str| folder.eq_ignore_ascii_case("bin");
    folders.first().is_some_and(is_bin)
        && folders
            .iter()
            .any(|folder| folder.to_ascii_lowercase().contains("git"))
}

/// A folder as Git Bash calls it: `/c/Users/me`, `//server/share/x`, or `C:/Users/me` from `pwd -W`. `None` for those
/// that only it knows, such as `/usr`.
fn folder_of_git(reported: &str) -> Option<LocalPath> {
    let path = match reported.strip_prefix('/') {
        Some(rest) if !rest.starts_with('/') => {
            let drive = rest.chars().next().filter(char::is_ascii_alphabetic)?;
            let inside = &rest[1..];
            if !inside.is_empty() && !inside.starts_with('/') {
                return None;
            }
            format!("{drive}:\\{}", inside.trim_start_matches('/'))
        }
        _ => reported.to_owned(),
    };
    LocalPath::parse(&path.replace('/', "\\"))
}

impl Launch {
    /// `secret` goes into the prompts.
    pub(crate) fn start(&self, secret: &str) -> Start {
        let mut start = Start {
            program: self.shell.program.clone(),
            arguments: Vec::new(),
            folder: self.folder.clone(),
            environment: vec![
                ("COLORTERM".into(), Some("truecolor".into())),
                ("TERM_PROGRAM".into(), Some("Bex".into())),
                // Bex may have been started from another terminal.
                ("WT_SESSION".into(), None),
                ("WT_PROFILE_ID".into(), None),
            ],
            marks_prompt: false,
            secret: secret.to_owned(),
            lends_drive: None,
        };
        if cfg!(not(windows)) {
            let term = Some("xterm-256color".to_owned());
            start.environment.push(("TERM".into(), term));
        }
        start.environment.extend(self.environment.iter().cloned());
        let exact = |text: &str| Argument::Exact(text.to_owned());
        let written = |text: String| Argument::Written(text);
        if let Some(arguments) = &self.shell.arguments {
            start.arguments.push(written(arguments.clone()));
        }
        let plain = self.shell.arguments.is_none();
        match (&self.shell.kind, &self.command) {
            (ShellKind::Cmd, command) => {
                let share = self.folder.as_ref().filter(|folder| folder.is_unc());
                start.marks_prompt = command.is_none();
                if start.marks_prompt && plain {
                    start.lends_drive = share.cloned();
                }
                if share.is_some() {
                    start.folder = None;
                }
                // cmd can't start in a folder on a share. `pushd` gives the share a drive letter.
                let enter = share.map(|folder| format!("pushd \"{}\"", folder.display()));
                let run = match (enter, command) {
                    (Some(enter), Some(command)) => Some(format!("{enter} && {command}")),
                    (enter, command) => enter.or(command.clone()),
                };
                if let Some(run) = run.filter(|_| plain) {
                    let stay = if command.is_some() { "/c" } else { "/k" };
                    // With /s, cmd takes off exactly the outer quotes and leaves the rest alone.
                    start
                        .arguments
                        .push(written(format!("/s {stay} \"{run}\"")));
                }
            }
            (ShellKind::PowerShell, Some(command)) => {
                start
                    .arguments
                    .extend([exact("-NoLogo"), exact("-Command"), exact(command)]);
            }
            (ShellKind::PowerShell, None) if plain => {
                let prompt = POWERSHELL_PROMPT.replace("SECRET", secret);
                let arguments = ["-NoLogo", "-NoExit", "-Command", &prompt];
                start.arguments.extend(arguments.map(exact));
            }
            (ShellKind::Wsl(distribution), command) => {
                start.arguments.extend([exact("-d"), exact(distribution)]);
                if let Some(folder) = &self.folder {
                    let folder = folder.display();
                    start.arguments.extend([exact("--cd"), exact(&folder)]);
                    // wsl.exe goes there itself, and also takes folders that Windows programs can't start in.
                    start.folder = None;
                }
                if let Some(command) = command {
                    start
                        .arguments
                        .extend(["--", "sh", "-c", command].map(exact));
                }
                // Tells wsl.exe which variables to hand on.
                let passed = "COLORTERM:TERM_PROGRAM".to_owned();
                start.environment.push(("WSLENV".into(), Some(passed)));
            }
            (ShellKind::GitBash, None) if plain => {
                start.arguments.extend(["--login", "-i"].map(exact));
                let mut set = |name: &str, value: String| {
                    start.environment.push((name.into(), Some(value)));
                };
                if self.folder.is_some() {
                    // Its profile goes to the home folder otherwise.
                    set("CHERE_INVOKING", "1".into());
                }
                // What Git Bash's own window says. The programs in it would otherwise take this for an old console.
                set("TERM", "xterm-256color".into());
                set("PROMPT_COMMAND", "__bex".into());
                // How bash hands functions to a bash that it starts.
                let prompt = BASH_PROMPT.replace("SECRET", secret);
                set("BASH_FUNC___bex%%", prompt);
            }
            (ShellKind::GitBash | ShellKind::Other, Some(command)) => {
                start.arguments.extend([exact("-c"), exact(command)]);
            }
            _ => {}
        }
        start
    }
}

/// The value of PROMPT that shows `prompt` and reports the folder and the ends of the prompt around it.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn cmd_prompt(prompt: &str, secret: &str) -> String {
    format!(r"$e]133;D$e\$e]133;A;aid={secret}$e\$e]9;9;$P$e\{prompt}$e]133;B$e\")
}

/// Runs after the person's profile and wraps the prompt they have, whether it is their own, oh-my-posh or the default.
///
/// Only single quotes, because it travels on a command line. What a prompt may show is kept: `$?` and
/// `$LASTEXITCODE` are what the last command left. Reading a line goes through PSReadLine's function, which is wrapped
/// to say when a command starts. It is also the one to say where the shell is if the prompt didn't, because somebody
/// has put another in its place: loading the profile again does that.
///
/// Where a company allows only its own programs, PowerShell doesn't let scripts call .NET. `Write-Host` works there,
/// but ends up in transcripts.
///
/// PSReadLine makes the last letters of the prompt red while there is a mistake in the line. It finds out for itself
/// which those are, once, but not from inside the function that is wrapped here. So it is told, unless the person did.
/// It only works for a prompt that ends with these letters, without a mark after them.
///
/// Without PSReadLine, removed after the start, the wrapped function reads nothing and PowerShell reads the line itself.
/// No command has started then.
const POWERSHELL_PROMPT: &str = concat!(
    "$global:__bex=@{prompt=$function:prompt;read=$function:PSConsoleHostReadLine;ran=$false;told=$false;",
    "here={",
    "$e=[string][char]27;$st=$e+'\\';$out=$e+']133;A;aid=SECRET'+$st;",
    "$at=$ExecutionContext.SessionState.Path.CurrentLocation;",
    "if($at.Provider.Name -eq 'FileSystem'){$out+=$e+']9;9;'+$at.ProviderPath+$st};",
    "$out};",
    "say={",
    "if($ExecutionContext.SessionState.LanguageMode -eq 'FullLanguage'){[Console]::Write($args[0])}",
    "else{Write-Host $args[0] -NoNewline}}};",
    "function global:prompt{",
    "$ok=$?;$code=$global:LASTEXITCODE;Set-StrictMode -Off;",
    "$e=[string][char]27;$st=$e+'\\';$out='';",
    "if($global:__bex.ran){",
    "$out+=$e+']133;D;'+$(if($ok){0}elseif($code){$code}else{1})+$st};",
    "$first=-not $global:__bex.ran;$global:__bex.ran=$true;$global:__bex.told=$true;",
    "$out+=& $global:__bex.here;",
    "$global:LASTEXITCODE=$code;",
    "if(-not $ok){Write-Error 'x' -ErrorAction Ignore};",
    "$text=(& $global:__bex.prompt) -join ' ';",
    "if($first -and $global:__bex.read -and $text -match '^[^\\x1b]*?(\\S\\s*)$' ",
    "-and $ExecutionContext.SessionState.LanguageMode -eq 'FullLanguage'){",
    "$set=[Microsoft.PowerShell.PSConsoleReadLine]::GetOptions();",
    "if(-not $set.PromptText){$set.PromptText=$Matches[1]}};",
    "$global:LASTEXITCODE=$code;",
    "$out+$text};",
    "if($global:__bex.read){function global:PSConsoleHostReadLine{",
    "$ok=$?;Set-StrictMode -Off;",
    "$e=[string][char]27;$st=$e+'\\';",
    "if(-not $global:__bex.told){",
    "& $global:__bex.say ($e+']133;D'+$st+(& $global:__bex.here)+$e+']133;B'+$st)};",
    "$global:__bex.told=$false;",
    "if(-not $ok){Write-Error 'x' -ErrorAction Ignore};",
    "$line=& $global:__bex.read;",
    "if($null -ne $line){& $global:__bex.say ($e+']133;C'+$st)};",
    "$line}}",
);

/// A function for bash that is its `PROMPT_COMMAND` when it starts. So it runs before the first prompt, after all the
/// person's own files, and then sets up what runs before every prompt:
///
/// - It is a command of its own, the last one, because others may make a new `PS1` each time. Before 5.1 bash knew only
///   one, so there it is a line at the end.
/// - It reports the last exit code, the prompt with the secret, and the folder. Bex understands `/c/x` and `//server/x`.
///   Of others, such as `/tmp`, only `pwd -W` knows where they are. That starts a process, which takes long in Git Bash,
///   so it is asked only when the folder has changed.
/// - `PS1` gets a mark without the secret, because Ctrl+L shows the prompt again without running any of this.
/// - `PS0` is what bash shows when a command starts.
///
/// `$?` stays what the last command left, for the prompt and for the other commands. What a program started from here
/// inherits has nothing of this.
const BASH_PROMPT: &str = r#"() {
local code=$?
__bex() { return $?; }
export -nf __bex
export -n PROMPT_COMMAND
__bex_prompt() {
local code=$? e=$'\e' st=$'\e\\' at=$PWD
if [[ $at != /[a-zA-Z] && $at != /[a-zA-Z]/* && $at != //* ]]; then
if [[ $at != "${__bex_from-}" ]]; then
__bex_from=$at
__bex_at=$(builtin pwd -W)
fi
at=$__bex_at
fi
builtin printf %s "$e]133;D;$code$st$e]133;A;aid=SECRET$st$e]9;9;$at$st"
[[ ${PS1-} == *']133;A'* ]] || PS1='\[\e]133;A\e\\\]'${PS1-}
[[ ${PS0-} == *']133;C'* ]] || PS0='\e]133;C\e\\'${PS0-}
return $code
}
if (( BASH_VERSINFO[0] * 100 + BASH_VERSINFO[1] >= 501 )); then
PROMPT_COMMAND+=(__bex_prompt)
else
PROMPT_COMMAND+=$'\n__bex_prompt'
fi
__bex_code() { return $1; }
__bex_code $code
__bex_prompt
}"#;

/// Quotes one argument the way the C runtime and .NET take it apart again.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn quote_argument(argument: &str, line: &mut String) {
    let plain = !argument.is_empty() && !argument.contains([' ', '\t', '\n', '"']);
    if plain {
        line.push_str(argument);
        return;
    }
    line.push('"');
    let mut backslashes = 0;
    for char in argument.chars() {
        match char {
            '\\' => backslashes += 1,
            '"' => {
                // Those before a quote count double, and the quote needs one of its own.
                line.extend(std::iter::repeat_n('\\', backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        line.push(char);
    }
    line.extend(std::iter::repeat_n('\\', backslashes));
    line.push('"');
}

/// The shells on this computer, the best first. The first is the default.
///
/// Blocks: looks for files and in the registry.
pub fn installed() -> Vec<Shell> {
    #[cfg(windows)]
    return crate::win::shells::installed();
    #[cfg(not(windows))]
    {
        let program = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let name = program.rsplit('/').next().unwrap_or("sh").to_owned();
        vec![
            Shell::new(&name, &name, ShellKind::Other, program),
            Shell::new("sh", "sh", ShellKind::Other, "/bin/sh".into()),
        ]
    }
}

/// The shell with this id, name or program, or the first one.
pub fn choose<'a>(shells: &'a [Shell], wanted: Option<&str>) -> Option<&'a Shell> {
    let is = |shell: &&Shell| {
        wanted.is_some_and(|wanted| {
            [&shell.id, &shell.name, shell.program_name()]
                .iter()
                .any(|name| name.eq_ignore_ascii_case(wanted))
        })
    };
    shells.iter().find(is).or(shells.first())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(kind: ShellKind) -> Shell {
        Shell::new("x", "x", kind, r"C:\x\x.exe".into())
    }

    fn local(path: &str) -> LocalPath {
        LocalPath::parse(path).unwrap()
    }

    fn line(start: &Start) -> String {
        let mut line = String::new();
        for argument in &start.arguments {
            line.push(' ');
            match argument {
                Argument::Exact(text) => quote_argument(text, &mut line),
                Argument::Written(text) => line.push_str(text),
            }
        }
        line
    }

    #[test]
    fn quoting_arguments() {
        for (argument, quoted) in [
            ("abc", "abc"),
            ("", r#""""#),
            ("a b", r#""a b""#),
            (r"a\b", r"a\b"),
            (r"C:\a b\", r#""C:\a b\\""#),
            (r#"say "hi""#, r#""say \"hi\"""#),
            (r#"a\"b"#, r#""a\\\"b""#),
        ] {
            let mut line = String::new();
            quote_argument(argument, &mut line);
            assert_eq!(line, quoted);
        }
    }

    #[test]
    fn clearing() {
        let keys = |kind, modes| {
            let keys = shell(kind).clear_keys(modes)?;
            Some(String::from_utf8(keys).unwrap())
        };
        // Not an ESC with a letter after it: that is Alt.
        let old = keys(ShellKind::Cmd, Modes::empty());
        assert_eq!(old.as_deref(), Some("\x1b[F\x1b[1;5Hcls\r"));
        let new = keys(ShellKind::Cmd, Modes::WINDOWS_KEYS);
        assert!(new.is_some_and(|keys| keys.ends_with("_cls\r")));
        assert_eq!(keys(ShellKind::Other, Modes::empty()), None);
    }

    #[test]
    fn cmd() {
        let mut launch = Launch::new(shell(ShellKind::Cmd), Some(local(r"C:\a b")));
        let start = launch.start("s3cret");
        assert_eq!(
            (line(&start), start.folder),
            (String::new(), launch.folder.clone())
        );
        launch.command = Some(r#"dir "C:\Program Files" & echo hi"#.into());
        assert_eq!(
            line(&launch.start("")),
            r#" /s /c "dir "C:\Program Files" & echo hi""#
        );
        launch.folder = Some(local(r"\\srv\share\x"));
        launch.command = None;
        let start = launch.start("s3cret");
        assert_eq!(line(&start), r#" /s /k "pushd "\\srv\share\x"""#);
        assert_eq!((start.folder, start.lends_drive), (None, launch.folder));
    }

    #[test]
    fn powershell() {
        let mut launch = Launch::new(shell(ShellKind::PowerShell), Some(local(r"\\srv\share")));
        let start = launch.start("s3cret");
        assert!(line(&start).starts_with(" -NoLogo -NoExit -Command \"$global:__bex="));
        assert_eq!(start.folder, launch.folder);
        assert!(!POWERSHELL_PROMPT.contains('"'));
        assert!(POWERSHELL_PROMPT.contains("$out+$text};"), "PSReadLine");
        assert!(line(&start).contains("aid=s3cret") && !line(&start).contains("SECRET"));
        launch.command = Some("Write-Host \"a b\"".into());
        assert_eq!(
            line(&launch.start("")),
            r#" -NoLogo -Command "Write-Host \"a b\"""#
        );
    }

    #[test]
    fn defined_by_the_person() {
        let git = Shell::custom("Git Bash", r#""C:\Program Files\Git\bin\bash.exe" -l -i"#);
        assert_eq!(
            (git.program.as_str(), &git.kind),
            (r"C:\Program Files\Git\bin\bash.exe", &ShellKind::GitBash)
        );
        assert_eq!(line(&Launch::new(git.clone(), None).start("")), " -l -i");
        assert_eq!(git.program_name(), "bash.exe");
        let dev = Shell::custom("Dev", r#"%comspec% /k "C:\vs\vars.bat""#);
        assert_eq!(dev.program, "%comspec%");
        let mine = Shell::custom("Mine", r"C:\tools\PWSH.EXE");
        assert_eq!(mine.kind, ShellKind::PowerShell);
        assert!(line(&Launch::new(mine, None).start("")).contains("-NoExit"));
        let bare = Shell::custom("Bare", "powershell -NoProfile");
        assert_eq!(line(&Launch::new(bare, None).start("")), " -NoProfile");
    }

    #[test]
    fn dropped_files() {
        let paths = [local(r"C:\it's\a b.txt"), local(r"\\srv\s\x")];
        assert_eq!(
            shell(ShellKind::Cmd).quote(&paths),
            r#""C:\it's\a b.txt" "\\srv\s\x""#
        );
        assert_eq!(
            shell(ShellKind::PowerShell).quote(&paths),
            r"'C:\it''s\a b.txt' '\\srv\s\x'"
        );
        assert_eq!(
            shell(ShellKind::Wsl("U".into())).quote(&paths[..1]),
            r"'/mnt/c/it'\''s/a b.txt'"
        );
        assert_eq!(
            shell(ShellKind::GitBash).quote(&paths),
            r"'/c/it'\''s/a b.txt' '//srv/s/x'"
        );
    }

    #[test]
    fn folders_in_linux() {
        let wsl = shell(ShellKind::Wsl("Ubuntu".into()));
        let folder = |path| wsl.folder(path).unwrap().display().into_owned();
        assert_eq!(folder("/mnt/c/Users/me"), r"C:\Users\me");
        assert_eq!(folder("/mnt/d"), r"D:\");
        assert_eq!(folder("/home/me"), r"\\wsl.localhost\Ubuntu\home\me");
        assert_eq!(folder("/mnt/data/x"), r"\\wsl.localhost\Ubuntu\mnt\data\x");
        assert_eq!(
            shell(ShellKind::Cmd).folder(r"C:\x"),
            LocalPath::parse(r"C:\x")
        );
    }

    #[test]
    fn git_bash() {
        let git = Shell::custom("Git", r#""C:\Program Files\Git\bin\bash.exe""#);
        let launch = Launch::new(git.clone(), Some(local(r"D:\a b")));
        let start = launch.start("s3cret");
        assert_eq!(line(&start), " --login -i");
        assert_eq!(start.folder, launch.folder);
        let variable = |start: &Start, name: &str| {
            let mut all = start.environment.iter();
            all.find(|(other, _)| other == name)?.1.clone()
        };
        assert_eq!(variable(&start, "CHERE_INVOKING").as_deref(), Some("1"));
        let prompt = variable(&start, "BASH_FUNC___bex%%").unwrap();
        assert!(prompt.starts_with("() {") && prompt.ends_with('}'));
        assert!(prompt.contains("aid=s3cret") && !prompt.contains("SECRET"));
        let start = Launch::new(git, None).start("");
        assert_eq!(variable(&start, "CHERE_INVOKING"), None);

        for other in [
            r"C:\Windows\System32\bash.exe",
            r"C:\cygwin64\bin\bash.exe",
            r"C:\Git\bash.exe",
            "bash",
        ] {
            assert_eq!(Shell::custom("x", other).kind, ShellKind::Other, "{other}");
        }
        for git in [
            r"D:\PortableGit\bin\bash.exe",
            r"C:\scoop\apps\git\current\usr\bin\BASH",
        ] {
            assert_eq!(Shell::custom("x", git).kind, ShellKind::GitBash, "{git}");
        }
    }

    #[test]
    fn folders_in_git_bash() {
        let git = shell(ShellKind::GitBash);
        for (reported, folder) in [
            ("/c/Users/me", Some(r"C:\Users\me")),
            ("/d", Some(r"D:\")),
            ("/z/שלום עולם", Some(r"Z:\שלום עולם")),
            ("//server/share/x", Some(r"\\server\share\x")),
            (
                "C:/Program Files/Git/usr",
                Some(r"C:\Program Files\Git\usr"),
            ),
            ("/usr/bin", None),
            ("/", None),
            ("", None),
            ("/שלום", None),
        ] {
            assert_eq!(git.folder(reported), folder.map(local), "{reported}");
        }
        assert_eq!(
            git.folder_in_title("MINGW64:/c/x y"),
            Some(local(r"C:\x y"))
        );
        for title in ["MINGW64:/usr", "vim: /c/x", "/c/x", "MINGW64:x", ":/c/x"] {
            assert_eq!(git.folder_in_title(title), None, "{title}");
        }
        let cmd = shell(ShellKind::Cmd);
        assert_eq!(cmd.folder_in_title("MINGW64:/c/x"), None);
    }

    #[test]
    fn choosing() {
        let shells = [
            Shell::new(
                "pwsh",
                "PowerShell",
                ShellKind::PowerShell,
                r"C:\7\pwsh.exe".into(),
            ),
            Shell::new(
                "cmd",
                "Command Prompt",
                ShellKind::Cmd,
                r"C:\Windows\cmd.exe".into(),
            ),
        ];
        let id = |wanted| choose(&shells, wanted).unwrap().id.as_str();
        assert_eq!(id(None), "pwsh");
        assert_eq!(id(Some("cmd.exe")), "cmd");
        assert_eq!(id(Some("command prompt")), "cmd");
        assert_eq!(id(Some("git-bash")), "pwsh", "it was uninstalled");
    }
}
