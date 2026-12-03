// English: the reference dictionary. Every other language must define
// exactly these keys (checked by TypeScript through Messages).
export const en = {
  language: {
    title: 'Language',
    hint: 'The language of GramVault. The guide and the website are in English.',
    label: 'Language',
  },
  setup: {
    steps: {
      welcome: 'Welcome',
      credentials: 'API credentials',
      signIn: 'Sign in',
      archive: 'Archive',
      ready: 'Ready',
    },
    navigation: 'Setup',
    stepOf: 'Step {step} of {total}',
    next: 'Next',
    back: 'Back',
    welcome: {
      title: 'Welcome to GramVault',
      intro: 'A file explorer for your files, in a private channel of your Telegram account. Before you start, three things to know.',
      telegram: 'GramVault uses the Telegram API. It is an unofficial, free and open source client, and it is not affiliated with Telegram.',
      encryption: 'Files stay on Telegram’s servers without end-to-end encryption: do not use it for sensitive data, and keep a copy of what matters.',
      inactive: 'Telegram deletes inactive accounts with all their data, after 18 months by default. You can change the period in Telegram’s privacy settings: it is Telegram’s rule, not GramVault’s.',
    },
  },
};
