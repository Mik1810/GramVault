import type { Messages } from '../index';

export const it: Messages = {
  language: {
    title: 'Lingua',
    hint: 'La lingua di GramVault. La guida e il sito sono in inglese.',
    label: 'Lingua',
  },
  setup: {
    steps: {
      welcome: 'Benvenuto',
      credentials: 'Credenziali API',
      signIn: 'Accesso',
      archive: 'Archivio',
      ready: 'Pronto',
    },
    navigation: 'Configurazione',
    stepOf: 'Passo {step} di {total}',
    next: 'Avanti',
    back: 'Indietro',
    welcome: {
      title: 'Benvenuto in GramVault',
      intro: 'Un file explorer per i tuoi file, in un canale privato del tuo account Telegram. Prima di iniziare, tre cose da sapere.',
      telegram: 'GramVault usa l’API di Telegram. È un client non ufficiale, gratuito e open source, e non è affiliato a Telegram.',
      encryption: 'I file restano sui server di Telegram senza cifratura end-to-end: non usarlo per dati sensibili, e tieni una copia di ciò che conta.',
      inactive: 'Telegram cancella gli account inattivi con tutti i loro dati, di default dopo 18 mesi. Il periodo si cambia nelle impostazioni di privacy di Telegram: è una regola di Telegram, non di GramVault.',
    },
  },
};
