# FX2 Logic

Analizzatore di stati logici per i **logic analyzer economici con chip Cypress FX2**
(cloni Saleae a 8 canali / 24 MHz, per esempio AZ-Delivery). Scritto in **Rust + egui**:
veloce anche su catture lunghe, con misure automatiche di frequenza e duty cycle.

Nato per verificare i PWM del progetto
[tennis-tutor-esp32](https://github.com/sdiricco/tennis-tutor-esp32), ma funziona con
qualsiasi segnale digitale.

## Cosa fa

- **Cattura** da logic analyzer FX2 (tramite `sigrok-cli`, driver `fx2lafw`), da 100 kHz a
  24 MHz, con **trigger** su un fronte di salita/discesa di qualsiasi canale.
- **Forme d'onda** fluide a qualsiasi zoom, anche con milioni di fronti. Nei tratti densi
  (es. un PWM visto da lontano) l'altezza del riempimento è il duty: si vede la rampa.
- **Misure automatiche** per canale: stato (sempre alto/basso, PWM), frequenza, duty,
  periodo min/max (jitter), durata dell'impulso alto, numero di fronti. Sull'area visibile,
  tra i due cursori o su tutta la cattura.
- **Rampa**: grafico del duty nel tempo, per controllare le rampe di avvio dei motori.
- **Cursori** A e B con Δt e 1/Δt; livelli di tutti i canali sotto il mouse.
- **Preset "Sparapalle"**: nomi dei canali e controllo che avanti e indietro del ponte H
  dell'alimentatore non siano mai attivi insieme.
- **Salva / Apri** le catture (`.fx2l`, contengono solo i fronti: file piccoli).
- **Demo**: un avvio simulato dello sparapalle, per provare tutto senza hardware.

## Installazione (macOS)

```bash
brew install sigrok-cli         # driver del logic analyzer (include il firmware fx2lafw)
cargo run --release             # compila e avvia
```

Serve Rust (https://rustup.rs). Non servono altri driver: sigrok carica da solo il
firmware sul logic analyzer quando lo colleghi.

> Il logic analyzer può essere usato da **un solo programma alla volta**: se è aperto
> PulseView, chiudilo prima di catturare.

## Collegamenti

Sul logic analyzer i canali sono scritti **CH1…CH8**, nel programma sono **D0…D7**
(CH1 = D0, CH2 = D1, …). Collega sempre anche **GND** al GND del circuito.
Ingressi a 3,3/5 V: **mai** sulle uscite dei motori o su tensioni più alte.

Preset Sparapalle (ESP32):

| Logic analyzer | Canale | ESP32 | Segnale |
|---|---|---|---|
| CH1 | D0 | GPIO25 (D25) | PWM ruote |
| CH2 | D1 | GPIO27 (D27) | abilitazione ruote (trigger predefinito) |
| CH3 | D2 | GPIO18 (D18) | alimentatore avanti |
| CH4 | D3 | GPIO19 (D19) | alimentatore indietro |
| CH5 | D4 | GPIO32 (D32) | oscillatore |

## Uso

1. Scegli **Frequenza** (4 MHz va bene per PWM fino a qualche decina di kHz) e **Durata**.
2. Scegli il **Trigger** (es. "EN ruote ↑" per catturare un avvio) o "Nessuno".
3. **● Cattura**. Con il trigger, la cattura parte al primo fronte: avvia la macchina.
4. Guarda le **Misure** in basso, o la scheda **Rampa** per il duty nel tempo.

| Comando | Effetto |
|---|---|
| Rotella / due dita su e giù | zoom attorno al mouse |
| Due dita a lato, trascinare | spostamento |
| Clic / clic destro | cursore A / cursore B |
| Doppio clic, `F`, "Adatta" | tutta la cattura |
| `+` / `−` | zoom |
| `Esc` | toglie i cursori |

## Come funziona (e perché è veloce)

- **Acquisizione**: `sigrok-cli -d fx2lafw --config samplerate=… --samples … -O binary`
  scrive i campioni grezzi (1 byte = 8 canali) su stdout; il programma li legge a blocchi
  in un thread, con barra di avanzamento e annullamento.
- **Niente campioni in memoria**: per ogni canale si tengono solo il livello iniziale e la
  lista dei **fronti**. Un PWM a 20 kHz catturato a 4 MHz è 100 volte più piccolo.
- **Somme prefisse** del tempo alto: il duty di qualsiasi intervallo costa due ricerche
  binarie, indipendentemente dalla sua lunghezza.
- **Disegno per colonne di pixel**: con pochi fronti visibili si disegnano uno per uno;
  altrimenti per ogni colonna si calcolano fronti e duty con ricerche esponenziali che
  ripartono dalla colonna precedente, e le colonne uguali si uniscono.
- **Indice a blocchi** (16 byte ogni 1024 campioni, sta in cache): a zoom molto largo il
  disegno legge solo quello, senza toccare la lista dei fronti.

Risultato (test `big_capture_is_fast`, 10 milioni di fronti su un canale): misure in
~20 µs, un frame da 2400 colonne in ~30 µs per canale.

## Sviluppo

```bash
cargo test --release            # test (correttezza confrontata con calcolo "a forza bruta" + prestazioni)
cargo run --release -- --demo   # parte con la demo caricata
```

Prova automatica dell'interfaccia (senza logic analyzer), utile per controllare il disegno:

```bash
cargo run --release -- --demo --screenshot /tmp/shot.png               # tutta la cattura
cargo run --release -- --demo --view 2400,2400.25 --screenshot z.png   # zoom tra 2400 e 2400,25 ms
cargo run --release -- --demo --tab ramp --screenshot r.png            # scheda Rampa
```

| File | Contenuto |
|---|---|
| `src/analysis.rs` | fronti, somme prefisse, indice a blocchi, misure, duty nel tempo, sovrapposizioni |
| `src/capture.rs` | cattura con sigrok-cli, demo, salvataggio/apertura `.fx2l` |
| `src/wave.rs` | vista delle forme d'onda, righello, cursori, zoom |
| `src/app.rs` | finestra: barra, canali, misure, grafico della rampa |

## Limiti

- Sono limiti dell'hardware: 8 canali digitali, massimo 24 MHz, nessun ingresso analogico.
- A 24 MHz l'USB può non reggere a lungo: preferisci 4–12 MHz.
- Niente decoder di protocolli (UART, I2C, SPI) e niente visualizzazione continua in tempo
  reale: per ora si cattura e poi si analizza.
