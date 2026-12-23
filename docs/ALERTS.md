# Alerts

Seebeck compares every new reading with your limits. It sends alerts by Telegram, by email, or both. They work separately: each has its own queue and tries again by itself, so one failing does not delay the other.

- [Telegram](#telegram)
- [Email](#email)
- [Limits](#limits)
- [When an alert starts and ends](#when-an-alert-starts-and-ends)

## Telegram

1. In Telegram, write to **@BotFather** and create a bot. You get a token.
2. Start a chat with your bot, or add it to a group. Find out the ID of that chat. The ID of a group is negative.
3. On the web page, open **Settings → Telegram**. Enter the token and the chat ID, and switch on **Send alarms**.
4. Choose **Save and send a test**.

> [!NOTE]
> Telegram has been tested only with a stand-in for its server. No real message has been sent yet.

## Email

Seebeck sends email through a mailbox you already have. Open **Settings → Email** and enter the mail server, your username and password, and who gets the alerts. Switch on **Send alarms**. **Save and send a test** shows at once whether it works.

| Mailbox | Server | Port | Encryption | Password |
|---|---|---|---|---|
| Gmail | `smtp.gmail.com` | 587 | STARTTLS | an [app password](https://support.google.com/accounts/answer/185833), which needs 2-Step Verification |
| Your own or a company server | ask its administrator | 587 or 465 | STARTTLS or TLS | the one of that mailbox |

- Microsoft is ending password sign-in for sending mail (SMTP AUTH) in Microsoft 365, so those mailboxes may refuse. Signing in with Microsoft is not supported yet.
- A mail server with a private certificate works when the monitor's machine trusts its authority.
- After one email, the next one follows a minute later at the earliest and covers everything that happened in between.
- The password is stored in the monitor's database, which only its service account can read. The API, command line and logs never show it.

> [!NOTE]
> Email has been tested with a test mail server, not yet with a real mailbox.

## Limits

Change them under **Settings → Alarms**, for all machines or for a single one.

| Condition | Warning | Critical | Must last | At first |
|---|---|---|---|---|
| CPU temperature | 80 °C | 90 °C | 120 s | on |
| GPU temperature | 80 °C | 85 °C | 120 s | on |
| AMD GPU hotspot | 95 °C | 105 °C | 120 s | on |
| CPU use | 90 % | 98 % | 300 s | on |
| Memory use | 85 % | 95 % | 120 s | on |
| GPU memory (VRAM) use | 90 % | 98 % | 120 s | on |
| GPU use high | 95 % | 99 % | 600 s | off |
| GPU unexpectedly idle | below 5 % | | 1800 s | off |

Seebeck also reports problems with the machines themselves. All of these are on at first:

| Condition | Reported when |
|---|---|
| Host offline | 3 requests failed, or nothing was heard for 60 s |
| Stale readings | the machine answers, but its readings are older than 90 s, or it takes longer than 2500 ms to answer |
| Sensor errors | a sensor fails for 60 s |
| Missing hardware | a GPU or CPU temperature sensor that was seen before is gone |
| Clock differs | the clock of the machine differs by more than 300 s |

If you removed a GPU on purpose, choose **Accept hardware** for that machine under **Settings → Hosts**.

## When an alert starts and ends

- **Start:** the reading must stay above the limit for the time in the table. Warning and critical are timed separately.
- **Worse:** a warning that becomes critical sends a new message at once.
- **Reminder:** while an alert is open, you get a reminder every 60 minutes. You can change the time or switch it off.
- **End:** a new reading must be 2 °C or 3 percentage points below the limit. You can change both. Missing data never ends an alert.
- **Silence:** on the **Alerts** page you can silence one machine or all of them, for one condition or every condition, for a number of minutes. Silenced alerts are recorded but not sent.
