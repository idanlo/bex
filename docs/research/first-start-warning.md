# The question Windows asks when Bex starts, and how to end it

State of 25 December 2026, for `bex.exe` 0.1.3: one unsigned x86-64 file, used on PCs that have no internet.

The case this note is about: colleagues download `bex.exe` with Edge from an internal web page. When they start it, a
blue window asks whether they want to run it.

**In short**

1. Windows asks because Edge puts a hidden mark "from the internet" on the file. Pressing **Run** does not remove the
   mark, so the question comes at every start.
2. IT can end it for everybody by naming the page's address in the group policy "Site to Zone Assignment List" with the
   value `1` (Local intranet). Files downloaded after that carry no mark, and Bex starts without a question.
3. One person can do the same for themselves in Internet Options, or tick **Unblock** once for each downloaded copy.
4. Edge has a message of its own at the download. The setting does not end that one.

## What this rests on

Three kinds of statement are kept apart below: what somebody **saw**, what is **documented**, and what is **our
conclusion** and was not tried.

Seen, in two runs in the night of 25 December 2026:

- **The first run** (one test PC) put the mark on files by hand and tried shares, signatures and several settings.
- **The second run** (two test PCs) did the whole case with Edge: an internal-style page at
  `http://files.corp.example:8088/`, later also `https://files.corp.example:8443/`, then the real group policy.

All test PCs were virtual machines with copies of one Windows 11 Pro 24H2 (build 26100.4349, ARM64, Edge 159), outside a
company domain. "Without internet" means that firewall rules stopped `smartscreen.exe` and Edge from reaching
Microsoft. Where nothing else is said, a thing was seen once.

**Nothing was seen on Windows 10, on an Intel PC, on a PC in a company domain, or with a file server on another
computer.**

Two properties of the test PCs matter for reading the results:

- Smart App Control, a protection of Windows 11, was in evaluation mode (read on two of the three PCs).
- The intranet settings had already been switched on for the user (`AutoDetect` = 0, `IntranetName` = 1,
  `UNCAsIntranet` = 1). An untouched PC outside a domain may treat names without dots differently.

Documented: Microsoft's pages, and the [blog of Eric Lawrence](https://textslashplain.com/2024/11/15/best-practices-for-smartscreen-apprep/),
who works on Edge and Defender at Microsoft. The blog is first-hand, but not official documentation.

Names such as `03-owner-edge-list-unreachable.jpg` are pictures. They are not in the repository. Those that begin with
a number are in `shots/warning-page` of the project's cache folder, those that begin with `c` in `shots/warning`.

## 1. What happens on a PC without internet

Seen in the second run, over http:

1. **The download.** Edge's list says "Microsoft Defender SmartScreen was not able to scan bex.exe. You shouldn't keep
   it unless you're sure it's safe." The person chooses **...**, then **Keep**. That finishes the download, without a
   second question (`03-owner-edge-list-unreachable.jpg`).
2. **The mark.** The file has a hidden part named `Zone.Identifier` with `ZoneId=3`, which means internet, and the
   address of the page.
3. **The blue window**, word for word (`04-owner-blue-dialog.jpg`):

   > **SmartScreen can't be reached right now**
   >
   > Check your Internet connection. Microsoft Defender SmartScreen is unreachable and can't help you decide if this app
   > is ok to run.
   >
   > Publisher: Unknown Publisher\
   > File Type: .exe\
   > App: bex.exe
   >
   > **Run** / **Don't Run**

4. **After Run.** Bex starts, and the mark stays on the file. The second and the third start asked again
   (`05-owner-second-start-asks-again.jpg`). The first run saw the same at two starts (`c3-first.png`, `c3-second.png`).

Why the page counts as the internet: documented by Microsoft as [the dot rule](https://learn.microsoft.com/en-us/archive/blogs/ieinternals/the-intranet-zone).
An address with dots in its name, or an IP address, counts as the internet until somebody says otherwise, also when the
server stands in the same building.

## 2. What ends the blue window

### For everybody: the group policy

Computer Configuration, Administrative Templates, Windows Components, Internet Explorer, Internet Control Panel,
Security Page, **"Site to Zone Assignment List"**, Enabled. Add the page's address with the value `1`, Local intranet
([Microsoft's description](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-internetexplorer)).
In spite of its name it also governs Edge downloads and File Explorer.

Seen in the second run, with the policy `http://files.corp.example` = `1`: the freshly downloaded file had no mark, and
it started three times without a question (`09-cure-third-start-no-question.jpg`). The policy was written as local group
policy files and brought in by `gpupdate`. It was not set in a domain or in the Group Policy editor.

How to write the address:

| Entry | Covers | How we know |
| --- | --- | --- |
| `http://files.corp.example` or `https://files.corp.example` | Only that kind of address | Documented; Windows gave the same answer when asked for the zone. The http form was seen through download and start |
| `files.corp.example` | Both | The same. With the value `1` only the zone was asked |
| `*.corp.example` | `corp.example` and every name below it, which is wider than needed | Windows was asked for the zone |

No port number (the page ran on port 8088, the entry had none), no path, and no slash at the end.

- **For chosen users instead of PCs:** the same policy exists under User Configuration. Seen: Windows then puts the
  address in Local intranet. No download was made with this form.
- **Trusted sites (value `2`)** also ended the blue window: one start, over https
  (`12-https-trusted-started.jpg`). The file keeps a mark, with `ZoneId=2` instead of 3. The first run saw the same with a
  mark of 2 written by hand (`c5-zone2-unreachable.png`). Section 6 says when to prefer it.
- While the policy is on, users cannot assign sites themselves (documented). If the company already uses the list, add to
  it. That a second policy object with a list of its own may replace the first is our conclusion.

### What must happen afterwards

1. The policy has to reach the PC: at the next policy update, or with `gpupdate`.
2. Close all Edge windows and open Edge again. An Edge that was open before treated the next download as before
   (`07-policy-set-edge-not-restarted.jpg`; that file was not kept, so its mark was not read). No sign-out was needed.
3. Copies downloaded earlier keep their mark and keep asking (`10-old-copy-still-asks.jpg`). Download them again, or
   unblock them.

### For one person, without IT: the same setting by hand

Press Start, type "Internet Options", open it, then Security, Local intranet, Sites, Advanced. Type the page's address,
press Add, then Close, OK, OK. Close all Edge windows, open Edge again and download again.

Seen for `https://files.corp.example`: no mark, and one start without a question (`13-internet-options-by-hand.jpg`,
`16-by-hand-started-no-dialog.jpg`). For an address with http://, or for a share, the box "Require server verification
(https:) for all sites in this zone" must not be ticked (documented). If the lists cannot be changed, IT manages them.

### For one copy: Unblock

Right-click `bex.exe`, Properties, tick **Unblock** at the bottom of the General page, OK. Seen in the second run: the
mark was gone, and the next start did not ask (`06-properties-unblock.jpg`, `06b-after-unblock-no-question.jpg`). The
first run saw the same with PowerShell's `Unblock-File` (`c8-unblock-file.png`). It is needed once for each copy and each
new version.

If there is no "Unblock", the file is normally clean. A company can hide it, though, with the policy
["Hide mechanisms to remove zone information"](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-attachmentmanager)
(documented). If Windows still asks for a copy on the PC's own disk, ask IT.

### Without any of this: IT distributes the program

IT puts an unmarked `bex.exe` on the PCs with its own tool, for example into `C:\Program Files\Bex\`, with a Start menu
shortcut. Eric Lawrence writes that most such tools do not lead to SmartScreen checks. Not tried.

### Steps to give to a colleague

**From the web page**

1. Download `bex.exe` with Edge. If Edge says "Microsoft Defender SmartScreen was not able to scan bex.exe", move the
   mouse over that message, click the three dots, then **Keep**.
2. Open the folder with the download. Right-click `bex.exe`, choose **Properties**, tick **Unblock** at the bottom and press
   **OK**. If there is no "Unblock", the file is normally clean.
3. Double-click `bex.exe`. You can move it to another folder on your own disk first.

**From a network drive or share**

1. Copy `bex.exe` to your own disk first, for example to the desktop or `C:\Tools`.
2. Right-click **that copy**, choose **Properties**, tick **Unblock** if it is there, and press **OK**.
3. Start that copy, never the one on the network drive.

**In both cases**

- If you got a zip, unblock the zip in the same way before you unpack it.
- Do this again for each new version.
- If Windows still asks when you start the copy on your own disk, and there is no "Unblock", your IT department has probably
  hidden it. Ask them.
- When IT has added the page to the "Local intranet" zone, close all Edge windows, open Edge again and download `bex.exe`
  again. You then no longer need "Unblock". Edge's message in step 1 still comes.

## 3. What the setting does not cover

**Edge's own message at the download.** "Was not able to scan" came in every case without internet: with the site in the
internet zone, in Local intranet and in Trusted sites, over http and https (`08-policy-intranet-edge-restarted-still-complains.jpg`,
`15-by-hand-edge-still-complains.jpg`). The person chooses **...**, then **Keep**, once for each download.

Edge has policies for this. **We have not seen any of them work.**

| Edge policy | Meant for | What we know |
| --- | --- | --- |
| [`SmartScreenForTrustedDownloadsEnabled`](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-browser-policies/smartscreenfortrusteddownloadsenabled) = 0; in the editor "Force Microsoft Defender SmartScreen checks on downloads from trusted sources", Disabled | No check for downloads from this PC, the intranet and Trusted sites | Eric Lawrence recommends it together with the zone list. Microsoft: only on PCs in a domain or managed ones. On the test PC Edge ignored it |
| [`SmartScreenAllowListDomains`](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-browser-policies/smartscreenallowlistdomains), entry `1` = the site's name | No SmartScreen check for the named sites | The same condition, and also ignored on the test PC. Ignored too where the company uses Defender for Endpoint (documented) |
| [`ExemptFileTypeDownloadWarnings`](https://learn.microsoft.com/en-us/deployedge/microsoft-edge-browser-policies/exemptfiletypedownloadwarnings) = `[{"file_extension":"exe","domains":["tools.company.local"]}]` | A different message, that this type of file could harm the device, if it comes once the check is off | Documented, not tried. It does not stop SmartScreen's own warnings |

For the first two, the page `edge://policy` said "Error, Ignored" (`14-edge-policies-ignored-outside-a-domain.jpg`). IT can
look there on a company PC. The policies need Edge's policy templates.

**A rule that allows only approved programs** (AppLocker, App Control, Smart App Control). That is a block and not a
question, and only IT can allow Bex there.

## 4. Other ways of getting the file

On a PC without internet, with nothing set by IT. "Marked" means that the blue window comes at every start until the copy
is unblocked.

| Way | What happens | How we know |
| --- | --- | --- |
| Web page whose name has no dots, such as `http://bexfiles/` | Edge's message; then no mark, and one start without a question | Seen in the second run (`17-name-without-dots-edge.jpg`), on a PC whose intranet settings were already on |
| Share by its short name, `\\server\share`, started there | No question | Seen once (`c7-share-computername.png`); the name was the PC's own |
| The same, copied to the disk with File Explorer | No mark. An unmarked file on the disk starts silently | The missing mark was seen, this copy was not started. Other unmarked files were (`c1.png`, `c8-unblock-file.png`) |
| Share by a name with dots, `\\files.company.local\share`, started there | The grey window "Open File - Security Warning" at every start, although the file has no mark | Seen at two starts (`c7-share-dotted-first.png`, `c7-share-dotted-second.png`) |
| Share by IP address, started there | The same grey window | Seen once (`c7-share-ip.png`) |
| Drive letter mapped to a name with dots, started there | The same grey window | Seen once (`c7-mapped-drive-dotted.png`) |
| Copied with File Explorer from any of these three | **The copy is marked**, although the original is not | Marks seen for all three; the copy from the mapped drive was started and showed the blue window (`c7-copy-mapped-start.png`). File Explorer does this [since summer 2024](https://textslashplain.com/2016/04/04/downloads-and-the-mark-of-the-web/), says the blog |
| USB stick | A stick formatted with FAT32 cannot hold a mark (documented on the blog); an NTFS stick keeps the one the file had. Unblock the file before copying it | Not tried |
| Mail or chat | Usually marked, and many programs refuse an `.exe`. Send the address of the page or share instead | Documented on the blog, not tried |
| Zip, unpacked with File Explorer | File Explorer passes the zip's mark on to `bex.exe`. Unblock the zip before unpacking it | Documented on the blog, not tried |

The grey window says: "We can't verify who created this file. Are you sure you want to run this file?" and "This file is
in a location outside your local network." Its buttons are **Run** and **Cancel**. It has no box to stop it from asking.

**The short name counts as intranet by default only on PCs in a domain, or with a network connection that the company
manages** ([Microsoft](https://learn.microsoft.com/en-us/archive/blogs/ieinternals/the-intranet-zone)). On other PCs even
the short name may count as the internet. The test PCs are outside a domain, but their intranet settings were already on,
so they do not show what an untouched PC does. Check one copy: is there an "Unblock" in its Properties?

**The same policy helps for a share with dots in its name.** Seen in the first run: with the name in Local intranet there
was no question from the share, from the mapped drive or for a File Explorer copy, one start each
(`c7-share-dotted-intranet-policy.png`, `c7-mapped-intranet-policy.png`, `c7-copy-intranet-policy.png`). There the zone was
written straight into `ZoneMap\Domains` in the registry; the real policy was seen working for the web page only. List the
name exactly as people type it or as the mapped drive shows it. A DFS name such as `\\company.local\files` is a name of its
own, so the name of the server behind it is probably not enough (our conclusion).

**An IP address in the list is doubtful for shares.** [Microsoft's page KB 303650](https://support.microsoft.com/kb/303650),
which names Windows 10, says that listing one has no effect for a share opened by IP address, and that the server's name
must be used. [Another Microsoft page](https://learn.microsoft.com/en-us/microsoft-365-apps/security/internet-macros-blocked),
about Office macros, suggests the opposite. Nobody has tried it: give people the name.

## 5. What does not help

- **Pressing Run.** Both windows came again at the next start (seen, section 1 and 4).
- **Copying Bex to the PC's own disk with File Explorer, from a share with dots in its name.** The copy gets the mark
  (seen). A copy by PowerShell's `Copy-Item` got none, but that goes around the check, so it is not advice for colleagues.
- **Unblocking the file on such a share first.** The copy is marked anew. Copy first, then unblock the copy.
- **Writing the policy's registry value `ZoneMapKey` with a script.** Both runs saw no effect. The second tried seven
  spellings, and for one of them also `gpupdate /force`. It has to be a real group policy, which Windows turns into entries
  under `ZoneMap\Domains`.
- **Signing, as far as it was tried.** The first run signed a copy with a test certificate that the PC trusted. Without
  internet the same blue window came, only with the signer's name in place of "Unknown Publisher"
  (`c9-signed-unreachable.png`). The grey window for a share did not change and named nobody (`c9-signed-share-dotted.png`).
  Adding the signer to the user's Trusted Publishers changed neither. Not tried: the signer in the machine's Trusted
  Publishers, which only IT can fill, and certificates of a real company or public authority.

### Where the test PCs did not behave as documented

| Case | Documented on the blog | Seen |
| --- | --- | --- |
| With internet, marked, unsigned, unknown file | The blue window "Windows protected your PC", with **More info** and **Run anyway** | No window, in both runs, even for a copy with changed bytes that Microsoft cannot have known (`c2-changed-bytes-first.png`, `18-control-with-internet-no-dialog.jpg`). The mark stayed. Edge did object at the download: "bex.exe isn't commonly downloaded. Make sure you trust bex.exe before you open it.", then Keep, then Keep anyway (`01-edge-with-internet.jpg`) |
| SmartScreen switched off, marked file on the disk | The older window "Open File - Security Warning" takes over | No window in four tries (`c4-first.png`, `c4-policy-off-explorer-restarted.png`, `c4-setting-off.png`) |

We do not know why. Smart App Control in evaluation mode may be the reason. The blog says that SmartScreen's check of
programs is off while Smart App Control is *enabled*; about evaluation mode we found nothing. Microsoft says that Smart App
Control is off on [PCs in enterprise management](https://learn.microsoft.com/en-us/windows/security/application-security/application-control/smart-app-control).
So expect the documented behaviour on company PCs, not that of the test PCs.

## 6. What the setting weakens

For the one named site or server, and for **every** file on it, not only Bex:

- **Programs** from there start without this question. Whoever can put a file there can get it started on colleagues' PCs
  without a warning from Windows.
- **Office's Protected View** goes by the same mark, so files from there do not open in it for that reason.
- **Office's block on macros** goes by it too. Microsoft documents that macros are blocked in files with the internet mark,
  and in files on a share that is neither in Local intranet nor in Trusted sites. For a listed site or server that default
  block no longer applies, with the value `1` or `2`. Microsoft
  [recommends](https://learn.microsoft.com/en-us/microsoft-365-apps/security/internet-macros-blocked) a place that already
  counts as intranet over adding new ones, and Trusted sites over Local intranet in general.
- **Automatic sign-in.** Windows signs in by itself to sites in Local intranet. The test PC had that default; a sign-in was
  not tried. IT that does not want this for the page can use Trusted sites, value `2`.

So only trusted people should be able to publish there, and the list should name one address and not a whole domain.
SmartScreen stays on for everything else, and the setting does not change the antivirus.

Other settings are wider, and we do not ask for them:

| Setting | Why not |
| --- | --- |
| SmartScreen off (`EnableSmartScreen` = 0) | Takes the check away for every program. By the blog, the older window then comes instead |
| "Do not preserve zone information in file attachments" (`SaveZoneInformation` = 1) | No download on the PC is marked any more. Seen: an Edge download got no mark (`c10-savezone-policy.png`) |
| "Inclusion list for low file types" with `.exe` (`LowRiskFileTypes`) | Every program from the internet counts as harmless. Not tried |
| "Do not apply the Mark of the Web tag to files copied from insecure sources" (`DisableMotWOnInsecurePathCopy`) | Applies to all shares instead of one. Not tried |

## 7. Mail for IT

> Subject: Please add our internal download page to the "Local intranet" zone
>
> Hello,
>
> Colleagues download an internal program, bex.exe (a file explorer; one file, no installer, no administrator rights, not signed), from [PAGE ADDRESS]. Because our PCs cannot reach Microsoft, Windows shows "SmartScreen can't be reached right now" at every start of the downloaded file, also after Run.
>
> **1. The setting we ask for**
> Computer Configuration › Administrative Templates › Windows Components › Internet Explorer › Internet Control Panel › Security Page › "Site to Zone Assignment List" › Enabled.
> Add: `[tools.company.local]` = `1` (Local intranet)
>
> - Write the name exactly as people open it, one line for each name in use, with no port number, no path and no slash at the end. Without http:// or https:// it covers both; with one of them it covers only that one.
> - The same policy exists under User Configuration, if you prefer to set it for certain users instead of PCs.
> - Please set it as a real Group Policy. Writing the ZoneMapKey registry value directly had no effect in our test.
> - If you already use this list, please add to it. While it is on, users cannot assign sites to zones themselves.
> - Afterwards Edge must be closed and opened again. Copies downloaded earlier keep asking until they are downloaded again or unblocked in Properties.
> - Value `2` (Trusted sites) also removed the dialog in our test, if you prefer no automatic Windows sign-in to that site.
>
> **2. Edge's own message at the download**
> Edge still says "Microsoft Defender SmartScreen was not able to scan bex.exe" and people must choose … › Keep. The policy meant for this is Microsoft Edge › SmartScreen settings › "Force Microsoft Defender SmartScreen checks on downloads from trusted sources" › Disabled (SmartScreenForTrustedDownloadsEnabled = 0). It works only on domain-joined or managed PCs; our test PC was neither, and Edge ignored it there, so we have not seen it work. Two more Edge policies are meant for such messages, also not seen working: SmartScreenAllowListDomains (no SmartScreen check for the named site) and ExemptFileTypeDownloadWarnings (if Edge then warns about the file type .exe).
>
> **What changes**
> Files downloaded from that one site, not only bex.exe, no longer get the "from the internet" mark. Windows does not ask at their start, Office does not open them in Protected View, and Office's block on macros from the internet does not apply to them (with value 2 the macro block does not apply either). So please make sure only trusted people can publish on that page. SmartScreen stays on for everything else, and antivirus is unchanged.
>
> **Alternative**
> Distribute bex.exe with your software deployment tool. Then neither setting should be needed.
>
> **How far we tested**
> Windows 11 24H2 only, on test PCs outside a domain. Not Windows 10, so please try one PC of each kind first.
>
> Thank you

### Shorter variant: we give Bex out from a file share

> Subject: Please add our file server to the "Local intranet" zone
>
> Hello,
>
> Colleagues copy an internal program, bex.exe (a file explorer; one file, no installer, no administrator rights, not signed), from our file share `[\\files.company.local\tools]`. Windows treats a server name with dots as the internet. So it asks at every start from the share, and File Explorer marks the copies as "from the internet", which makes them ask at every start too.
>
> **The setting we ask for**
> Computer Configuration › Administrative Templates › Windows Components › Internet Explorer › Internet Control Panel › Security Page › "Site to Zone Assignment List" › Enabled.
> Add: `[files.company.local]` = `1` (Local intranet)
>
> - Write the name exactly as people type it, or as the mapped drive shows it, without backslashes and without the share. If we open the share through a DFS name such as `\\company.local\files`, the name of the server behind it is probably not enough. Listing company.local may cover more machines than this one, so please decide whether a short server name is the better way.
> - If people open the server by its IP address, please give them its name instead. One Microsoft page (KB 303650) says that listing an IP address has no effect for file shares.
> - If the server's short name (no dots) already counts as intranet on our PCs, nothing has to change for people who use it.
> - Please set it as a real Group Policy, and add to the list if you already use it.
> - Copies made earlier keep asking until they are copied again or unblocked in Properties.
>
> **What changes**
> Files copied from that server, not only bex.exe, no longer get the mark, and programs started directly from it no longer bring the question. Office does not open these files in Protected View because of the mark, and Office's block on macros from the internet does not apply to them. Windows may sign in to that server automatically. So please make sure only trusted people can write there. SmartScreen stays on for everything else, and antivirus is unchanged.
>
> **How far we tested**
> One Windows 11 24H2 PC outside a domain, with a share on that same PC and the zone written into the registry. We saw the real Group Policy work for a web page, not for a share. Not Windows 10, so please try one PC of each kind first.
>
> Thank you

## 8. What we could change in Bex

None of this is written. The first question on a new PC comes before Bex runs, so no code in Bex can prevent it.

| Change | What it would bring | What it needs from the owner |
| --- | --- | --- |
| Bex sees the mark on its own file and shows a line in Settings, About, with a button that opens the Properties of `bex.exe`, where the person ticks Unblock | Ends the repeated question for people who have a marked copy. The person decides, and a company that hides Unblock keeps its rule | A yes. It is a small feature; reading the mark must not happen on the main thread |
| Bex removes its own mark. **We advise against it** | Would end the question from the second start on | Nothing; please do not choose it. Malware does [the same](https://attack.mitre.org/techniques/T1553/005/), [Elastic publishes a rule](https://www.elastic.co/guide/en/security/8.19/mark-of-the-web-removal-by-an-unusual-process.html) that raises an alarm when an unusual program does it, and it goes around companies that hide Unblock |
| Sign with a certificate from the company's own authority | Without internet neither window goes away, as far as tried. Useful if IT allows programs by publisher: one rule instead of one for each version (our conclusion). Worthless outside the company | IT issues the certificate, keeps the key and signs each version |
| Sign with a certificate from a public authority | Without internet probably the same blue window with a name in it (our conclusion). With internet the name at once, and fewer warnings after weeks and hundreds of installs (documented). Smart App Control accepts it (documented) | A choice from the list below, a name that everybody sees, perhaps money |

### If we sign with a public certificate

- Windows judges the file and the signer. Unsigned, [each version starts at zero](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation);
  with one steady signer the reputation carries over. **The dearer EV certificates no longer give an advantage** with
  SmartScreen (documented by Microsoft).
- The key must be in certified hardware or a cloud service, and certificates issued since March 2026 last at most 460 days
  ([CA/Browser Forum](https://cabforum.org/working-groups/code-signing/requirements)). Sign with a time stamp, compute the
  checksums after signing, and keep the name the same when renewing.
- A PC that never had internet may lack a newer root certificate and then not show the name, until IT installs it (our
  conclusion).

| Offer, read on 25 December 2026 | Price | Condition, and the name people see |
| --- | --- | --- |
| [SignPath Foundation](https://signpath.org) | Free | Open source with an approved licence and a build that can be traced. Windows shows "SignPath Foundation" as the publisher |
| Certum Open Source, cloud | 49 euros | Open source. The certificate shows the person's own name, after "Open Source Developer" |
| [Microsoft Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart) | 9.99 dollars a month | Registered organisations in the countries listed there; private persons only in the US and Canada. Another Microsoft page lists fewer countries, and only the sign-up will tell |
| Certum Standard, cloud | from 209 euros | |
| SSL.com OV | 129 dollars a year, plus a key store | |
| Sectigo OV | about 536 dollars a year, for five years | |

The two offers for open source need a licence for Bex first: the repository has no `LICENSE` file for Bex itself.

## 9. What nobody has tried

1. Windows 10, all of it.
2. A PC in a company domain: the policy sent by the domain, and the two Edge policies that Edge ignored outside one.
3. An Intel PC, and a PC that has no network at all.
4. A file server on another computer, by its short name, its name with dots, a DFS name; and the real group policy for a
   share.
5. An IP address in the zone list.
6. The short name on an untouched PC outside a domain, where Windows detects the intranet by itself.
7. The zip: whether File Explorer passes the mark on, and whether an unblocked zip is clean. Bex is published as a zip too.
8. A download with the policy set for users, with `files.corp.example` = `1` (no http or https), or with `*.corp.example`.
9. `ExemptFileTypeDownloadWarnings` and `LowRiskFileTypes`; the policy set in the Group Policy editor.
10. The blue window for a page over https with nothing set. Windows was only asked for the zone: internet, as with http.
11. More than one start for Trusted sites, the setting by hand, the unblocked file and the name without dots.
12. Whether Windows really signs in by itself to the named site.
13. A company's or a public certificate; the signer in the machine's Trusted Publishers; a signed copy with internet.
14. Chrome, Firefox, mail, chat, a USB stick, IT's distribution tools.

## 10. Sentences for the README.txt in the package

For whoever builds the next package. "Old" is the text of the package 0.1.3. The new sentences follow what sections 1 to 4
say; if one of the open points in section 9 is tried first, take its result instead.

**STARTING IT, end of step 1.** Old:

```text
If there is no "Unblock", it is not needed.
```

New:

```text
If there is no "Unblock", the zip is normally clean. If Windows still asks when
you start Bex from your own disk, your IT department has probably hidden
"Unblock": ask them.
```

**STARTING IT, end of the paragraph after step 3.** Old:

```text
Copy it to the PC's own drive instead of starting it from a network share: it
starts faster, and Windows asks fewer questions.
```

New:

```text
Copy it to the PC's own drive instead of starting it from a network share: it
starts faster. Then right click the copy, Properties: if there is an "Unblock" at
the bottom, tick it and press OK, or Windows may ask at every start.
```

**WHAT WINDOWS MAY ASK, first point.** Old:

```text
- Copied from a USB stick, or from a share that belongs to your company network:
  usually no question at all. For some shares Windows shows "Open File -
  Security Warning, Unknown Publisher". Press Run.
```

New:

```text
- Copied from a share by its short name (\\server\share, no dots): on a PC in your
  company's domain there should be no question. The same goes for a USB stick, if
  the file was unblocked before it was copied there.

- From a share whose name has dots (\\files.company.local\share) or is an IP
  address, also behind a drive letter: Windows treats it as the internet. If you
  start Bex there, "Open File - Security Warning" comes every time: press Run. If
  you copy it from there with File Explorer, the copy is marked: unblock the copy
  once. For a name with dots your IT department can end both, with the policy
  "Site to Zone Assignment List" and the value 1. For an IP address that may not
  work: use the server's name.
```

**WHAT WINDOWS MAY ASK, second point, about files that came by browser, mail or chat.** Old:

```text
In one of our tests Windows asked at every start, in another not once.
```

New:

```text
Without internet it asked at every start in our tests, also after Run. With
internet it did not ask in our tests on Windows 11, but do not count on that.
If your company gives Bex out on an internal web page, your IT department can end
the question for everybody: the policy "Site to Zone Assignment List" with the
page's address and the value 1 (Local intranet). Then close Edge, open it again
and download Bex again. We saw this work on Windows 11, but did not try it on
Windows 10 or in a company domain.
```

**WHAT WINDOWS MAY ASK, the point about Edge.** Nothing is replaced. New at its end:

```text
Without internet Edge says "Microsoft Defender SmartScreen was not able to scan
bex.exe" instead. Click the three dots there, then "Keep". It does not ask a
second time.
```
