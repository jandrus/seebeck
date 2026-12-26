# Alerts

Seebeck compares every new reading with your limits. It sends alerts by Telegram, by email, or both. They work separately: each has its own queue and tries again by itself, so one failing does not delay the other.

- [Telegram](#telegram)
- [Email](#email)
- [Limits](#limits)
- [Disks](#disks)
- [When an alert starts and ends](#when-an-alert-starts-and-ends)

## Telegram

1. In Telegram, send `/newbot` to **@BotFather** and create a bot. You get a token.
2. Give the bot its [list of commands](#commands), so that Telegram suggests them.
3. [Find out the ID](#find-out-the-chat-id) of the chat that gets the alerts.
4. On the web page, open **Settings → Telegram**. Enter the token and the chat ID, and switch on **Send alerts**.
5. Choose **Save and send a test**.

Make a bot only for Seebeck. Telegram hands each message to one program only, so two programs with the same bot take messages away from each other.

### Find out the chat ID

1. Open your bot in Telegram, by the username you gave it. Tap **Start** and send it any message.
2. Open this address in a private browser window, with your token in place of `<TOKEN>`. The word `bot` stays directly in front of it:

   ```
   https://api.telegram.org/bot<TOKEN>/getUpdates
   ```

3. Look for `"chat":{"id":123456789`. The number is the chat ID.

**For a group,** add the bot to it and send `/start@your_bot_name` there, because bots do not see ordinary messages in a group. Use the ID of the entry with the type `group` or `supergroup`. It is negative, and the minus sign belongs to it.

| Answer | What to do |
|---|---|
| `"result":[]` | The token is right, but there is no message. If Seebeck already uses this bot, it takes the messages first, so switch off **Send alerts** while you look. Otherwise the message is still on its way. It can take a few minutes to appear, so reload the page now and then. If it stays empty, open the same address with `getMe` at the end. It names the bot that the token belongs to. |
| `401 Unauthorized` or `404 Not Found` | The token is wrong, or `bot` is missing in front of it. |

Treat the token like a password: whoever has it controls the bot.

### Commands

| Command | Answer |
|---|---|
| `/status` | how many machines are online, which ones do not answer, and whether anything is wrong |
| `/alerts` | the active alerts, the worst first, and for how long |
| `/nodes` | all machines with their state and temperatures, those that need attention first |
| `/host atlas` | alerts, temperatures, use and disks of the machine `atlas`. Without a name you get the list of machines |

To make Telegram suggest them when you type `/`, send `/setcommands` to **@BotFather**, choose your bot, and paste this list:

```text
status - See if all machines are fine
alerts - List active alerts
nodes - All machines and their state
host - Readings of one machine
```

- The commands work as soon as **Send alerts** is on. The list only adds the suggestions.
- They only read. Nobody can change a limit, mute an alert or see a password with them.
- The bot answers only in the chat whose ID is in the settings, and there it answers **everyone**, also when the web page needs an account. If you do not want that in a group, use a chat with the bot alone.
- No port has to be opened. The monitor asks Telegram for new messages.

**The bot does not answer?** In a group, write `/status@your_bot_name`. If that does not help, look into the log with `journalctl -u seebeck-monitor`. "Conflict" there means that another program uses the same bot.

## Email

Seebeck sends email through a mailbox you already have. Open **Settings → Email** and enter the mail server, your username and password, and who gets the alerts. Switch on **Send alerts**. **Save and send a test** shows at once whether it works.

| Mailbox | Server | Port | Encryption | Password |
|---|---|---|---|---|
| Fastmail | `smtp.fastmail.com` | 465 | TLS | an [app password](https://www.fastmail.com/help/articles/360058752854/). Basic plans do not include sending through a mail server |
| Gmail | `smtp.gmail.com` | 587 | STARTTLS | an [app password](https://support.google.com/accounts/answer/185833), which needs 2-Step Verification |
| Your own or a company server | ask its administrator | 587 or 465 | STARTTLS or TLS | the one of that mailbox |

- Microsoft is ending password sign-in for sending mail (SMTP AUTH) in Microsoft 365, so those mailboxes may refuse. Signing in with Microsoft is not supported yet.
- A mail server with a private certificate works when the monitor's machine trusts its authority.
- After one email, the next one follows a minute later at the earliest and covers everything that happened in between.
- The password is stored in the monitor's database, which only its service account can read. The API, command line and logs never show it.

> [!NOTE]
> The test message has been tested with a real mailbox at Fastmail, but not yet with Gmail or a company mail server. Alerts themselves were tested only with a test mail server.

## Limits

Every machine has its own limits. Click a machine on the dashboard, and then:

- **A card** at the top, such as **CPU temperature**, shows the limits of that reading. Click it to change them. The limits beside the charts and in the tables work the same way.
- **Alert limits**, the blue button at the top right, lists all limits of that machine.
- **Change this limit** beside an alert opens the limit that caused it.

While you type, the window shows the reading of this moment and what will happen, such as "Saving this ends the alert". Nothing changes before you save.

**A single GPU, disk or NVMe drive can differ from its machine.** Choose **Give own limits** beside it, for a card that always runs hot, for example. It then no longer follows the machine in that rule. You can also switch the rule off for this device only. **Follow** undoes this. A device keeps its limits while it is missing.

**Several machines at once.** Open **Same change on other machines** in that window and tick them. You see the old and the new limits of each before you save. They get this one rule, and their devices with own limits keep those.

**Defaults for new machines** are under **Settings → Alert limits**. A machine gets a copy of them when you add it. Changing the defaults later does not change the machines you have, unless you tick them in the same window. **Load the defaults…** gives a machine the current defaults again.

These are the defaults that Seebeck comes with:

| Condition | Warning | Critical | Must last | At first |
|---|---|---|---|---|
| CPU temperature | 80 °C | 90 °C | 120 s | on |
| GPU temperature | 80 °C | 85 °C | 120 s | on |
| AMD GPU hotspot | 95 °C | 105 °C | 120 s | on |
| CPU use | 90 % | 98 % | 300 s | on |
| Memory use | 85 % | 95 % | 120 s | on |
| GPU memory (VRAM) use | 90 % | 98 % | 120 s | on |
| Disk space | 90 %, and at most 50 GiB free | 95 %, and at most 20 GiB free | 60 s | on |
| Disk inodes | 90 % | 95 % | 60 s | on |
| NVMe temperature | 70 °C | 80 °C | 120 s | on |
| GPU use high | 95 % | 99 % | 600 s | off |
| GPU unexpectedly idle | below 5 % | | 1800 s | off |
| CPU unexpectedly idle | below 5 % | | 1800 s | off |

Seebeck also reports problems with the machines themselves. All of these are on at first:

| Condition | Reported when |
|---|---|
| Host offline | 3 requests failed, or nothing was heard for 60 s |
| Stale readings | the machine answers, but its readings are older than 90 s, or it takes longer than 2500 ms to answer |
| Sensor errors | a sensor fails for 60 s |
| Missing hardware | a GPU, NVMe drive or CPU temperature sensor that was seen before is gone |
| Disk not mounted | a local file system that was mounted before is gone for 120 s |
| Clock differs | the clock of the machine differs by more than 300 s |

If you removed a GPU or a disk on purpose, choose **Accept hardware** for that machine under **Settings → Hosts**.

## Disks

- **Two conditions for disk space.** A level is reached at its percentage, but only when no more than the given space is free as well. A disk of 20 TiB that is 95 % full still has 1 TiB free, and nobody needs to get up for that. The message names the percentage that counts for this disk. Set both sizes to 0 to use the percentage alone.
- **Inodes** limit the number of files. Very many small files can fill a disk that still has free space. FAT and Btrfs have no such limit.
- **USB sticks** and disks that were mounted read-only from the start are shown, but they do not raise alerts.
- **The critical temperature of the NVMe drive itself** stands next to its reading, for comparison. Only your limits decide.
- Disks are read every 30 seconds, so an alert can come up to a minute later than its time in the table.
- **Which disk or GPU it is.** Own limits belong to the device, not to its number or path: a disk is known by the UUID of its file system, a drive by its serial number, and a GPU by its UUID or, without one, by its slot. If you put another card without a UUID into the same slot, or replace a drive that reports no serial number of its own, the new one gets the limits of the old one. A GPU with neither a UUID nor a slot cannot have limits of its own.
- Network drives are never watched. [Which disks count](../README.md#how-it-works) is in the README, under "Which values are read".

## When an alert starts and ends

- **Start:** the reading must stay above the limit for the time in the table. Warning and critical are timed separately.
- **Worse:** a warning that becomes critical sends a new message at once.
- **Reminder:** while an alert is open, you get a reminder every 60 minutes. You can change the time or switch it off for each machine.
- **End:** a new reading must be 2 °C or 3 percentage points below the limit. You can change both. If you raise a limit above the reading, the alert ends at the next reading, without this margin. For a disk whose limit is close to 100 %, less is enough. Missing data never ends an alert.
- **Idle rules** work the other way round: every reading must be at or below the limit for the whole time. A single reading above it starts the time again, or ends the alert. A GPU that has powered itself down does not count as idle.
- **Mute:** the button beside an alert mutes everything about that machine for one hour. On the **Alerts** page you can also mute one machine or all of them, for one condition or every condition, for a number of minutes. Muted alerts are recorded but not sent. The command line and the HTTP API call this a silence.
