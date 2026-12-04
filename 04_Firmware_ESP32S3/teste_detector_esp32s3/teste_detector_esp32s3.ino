/*
 * ============================================================================
 * FIRMWARE DE TESTE E STREAMING — DETECTOR ACÚSTICO 3x INMP441 (ESP32-S3)
 * ============================================================================
 * Placa: Detector.kicad_pcb (ESP32-S3-DevKitC-1 N16R8)
 *
 * Pinagem Física da Placa:
 *   - GPIO 4  -> R1 (10R/22R) -> /BCLK (Clock compartilhado M1, M2, M3)
 *   - GPIO 5  -> R2 (10R/22R) -> /WS   (Word Select compartilhado M1, M2, M3)
 *   - GPIO 6  -> /DATA_A      -> M1 (Topo, L/R=GND -> Esq) + M2 (Direita, L/R=3V3 -> Dir)
 *   - GPIO 7  -> /DATA_B      -> M3 (Esquerda, L/R=GND -> Esq)
 *
 * Modos de Operação (funcionam simultaneamente!):
 *   1. MODO USB SERIAL (Plug & Play, sem precisar de Wi-Fi):
 *      Envia telemetria e pacotes de áudio pela porta USB a 921600 baud.
 *   2. MODO WI-FI UDP (Streaming em tempo real de 3 canais a 16 kHz):
 *      Envia pacotes UDP com os 3 canais sincronizados (M1, M2, M3) para o PC.
 *
 * Como compilar na Arduino IDE (ESP32 core 2.0.x ou 3.0.x):
 *   - Placa: "ESP32S3 Dev Module"
 *   - USB CDC On Boot: "Enabled" (se usar a porta USB nativa) ou "Disabled" (porta UART)
 * ============================================================================
 */

#include <Arduino.h>
#include <ctype.h>
#include <math.h>
#include <stdlib.h>
#include <WiFi.h>
#include <WiFiUdp.h>
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"
#include "freertos/queue.h"
#include "driver/i2s_std.h"
#include "driver/gpio.h"
#include "rom/gpio.h"
#include "soc/gpio_sig_map.h"
#include "mqtt_client.h"

// ================= CONFIGURAÇÃO DE REDE WI-FI (OPCIONAL) =================

const char* WIFI_SSID = "Cavalo_De_Troia1";       // Nome do seu Wi-Fi
const char* WIFI_PASS = "Cavalo1020301@";      // Senha do seu Wi-Fi
const char* SERVER_IP = "192.168.0.234";       // IP fallback (usado apenas se AUTO_DISCOVER_SERVER_FIRST == 0)
#define AUTO_DISCOVER_SERVER_FIRST     1       // 1 = procura servidor na rede (BSSR :5008) antes de transmitir; 0 = usa SERVER_IP fixo
#define SERVER_DISCOVERY_SETUP_WAIT_MS 6000UL  // Espera inicial no setup() pelo beacon BSSR antes de entrar no loop
const uint16_t SERVER_PORT = 5005;             // Porta UDP do servidor BackSense
const uint16_t MQTT_BROKER_PORT = 1883;        // Porta TCP do Broker MQTT 3.1.1 (embutido no BackSense)
const uint16_t LOCAL_AUDIO_UDP_PORT = 5009;    // Porta local para receber pedidos NACK (BSNK)
const uint16_t ID_DISCOVERY_PORT = 5008;       // Porta UDP P2P entre os ESP32s para eleição de ID (A, B, C...)
#define ENABLE_MQTT_CLIENT     1               // 1 = Cliente MQTT nativo (status, controle remoto e P2P)
// Resiliência de rede sobre UDP (sem quebra do TxBurstCanceller nem RTT bloqueante)
#define USE_ADPCM_DET5         1               // 1 = DET5 IMA-ADPCM 4:1 (384 B/pkt, ~515 kbps c/ FEC); 0 = DET4 PCM 16-bit (1455 B/pkt)
#define ENABLE_FEC_XOR         1               // Envia pacote de paridade FEC4 a cada 4 blocos (+25% banda)
#define FEC_GROUP_LEN          4               // K=4 pacotes por bloco FEC (recupera 1 perda isolada instantaneamente)
#define ENABLE_NACK_RETX       1               // Ring buffer de retransmissão seletiva sob pedido BSNK do servidor
#define RETX_RING_LEN          64              // ~480 ms em RAM/PSRAM para recuperar rajadas (2+ pacotes perdidos)
#define NACK_MAX_RETX_PER_LOOP 2               // Limite de reenvios por ciclo para não congestionar a fila UDP
// Potência TX reduzida (WIFI_POWER_11dBm suaviza picos de corrente no barramento 3V3 sem derrubar taxas curtas)
const wifi_power_t WIFI_TX_POWER = WIFI_POWER_11dBm;

// Se true, envia os pacotes binários de áudio também pela USB Serial
// Se false, envia um gráfico visual de barras (VU Meter) legível no Serial Monitor
volatile bool MODO_BINARIO_USB = false;

// ================= PINOS DA PLACA DETECTOR.KICAD_PCB =====================
#define PIN_I2S_BCLK    4   // GPIO4 -> R1 -> /BCLK
#define PIN_I2S_WS      5   // GPIO5 -> R2 -> /WS
#define PIN_I2S_DATA_A  6   // GPIO6 -> /DATA_A (M1 Esquerdo + M2 Direito)
#define PIN_I2S_DATA_B  7   // GPIO7 -> /DATA_B (M3 Esquerdo)
#define PIN_BOOT_BUTTON 0   // Botão físico BOOT (ativo em LOW) p/ disparo P2P
#ifndef RGB_BUILTIN
#define RGB_BUILTIN     48  // LED RGB endereçável onboard (ESP32-S3-DevKitC-1)
#endif

// ================= PARÂMETROS DE ÁUDIO I2S (NÍVEL 5: ALTA DEFINIÇÃO) ======
#define SAMPLE_RATE     32000
// 240 amostras/bloco = 1454 bytes por pacote UDP (< 1460 B sem fragmentação; 133,3 pac/s a 32 kHz)
#define BLOCK_SAMPLES   240
#define AUDIO_QUEUE_LEN 32     // ~240 ms de amortecimento entre captura I2S (Core 1) e rede (Core 0)
#define WARMUP_BLOCKS   68     // ~510 ms descartados no boot para acomodar wake-up do INMP441 e filtros

// Dinâmica (Nível 3): ganho moderado após DC Blocker + Soft Limiter apenas nos picos
#define AUDIO_GAIN_DB    9.0f   // +9 dB (~2.82x vs 24-bit full-scale; +3 dB acima do >> 15 original)
#define LIMITER_KNEE     0.70f  // Linear até 70% (±22937) para preservar fase/TDOA; suaviza acima disso

// Limpeza espectral (Nível 4/5): Passa-Faixa Butterworth 4ª ordem (-24 dB/oitava) + Notches Wi-Fi/Rede
#define HPF_CUTOFF_HZ    180.0f // Corta < 180 Hz (-24 dB/oct; abaixo da faixa TDOA >= 240 Hz)
static constexpr float LPF_CUTOFF_HZ = (SAMPLE_RATE * 0.42f < 7200.0f) ? (SAMPLE_RATE * 0.42f) : 7200.0f;
#define BIQUAD_STAGES    2      // 2 estágios em cascata = 4ª ordem Butterworth (-24 dB/oitava)
#define TX_NOTCH_Q       8.0    // Fator Q estreito: remove pulso TX sem alterar fase relativa (TDOA)
#define MAINS_NOTCH_Q    6.0    // Fator Q moderado para harmônicos da rede elétrica (120/240 Hz)
static constexpr double TX_PULSE_HZ = (double)SAMPLE_RATE / (double)BLOCK_SAMPLES;
struct NotchSpec {
    double freq_hz;
    double q;
};
static constexpr NotchSpec NOTCH_SPECS[] = {
    {TX_PULSE_HZ,       TX_NOTCH_Q},
    {2.0 * TX_PULSE_HZ, TX_NOTCH_Q},
    {3.0 * TX_PULSE_HZ, TX_NOTCH_Q},
    {120.0,             MAINS_NOTCH_Q},
    {240.0,             MAINS_NOTCH_Q}
};
static constexpr int NUM_NOTCHES = (int)(sizeof(NOTCH_SPECS) / sizeof(NOTCH_SPECS[0]));
// Fatores Q exatos de Butterworth 4ª ordem (resposta plana no passband, sem ripple)
static constexpr double BUTTERWORTH_4_QS[BIQUAD_STAGES] = {0.5411961001461970, 1.3065629648763766};

WiFiUDP udp;
WiFiUDP peer_udp;
static volatile bool wifi_conectado = false;
static volatile bool wifi_connecting = false;
static volatile uint32_t last_wifi_disc_ms = 0;
static char runtime_server_ip[24] = {0};
static uint16_t runtime_server_port = SERVER_PORT;
static uint16_t runtime_mqtt_port = MQTT_BROKER_PORT;
static volatile bool mqtt_server_changed = false;
static volatile bool server_discovered = (AUTO_DISCOVER_SERVER_FIRST == 0);
volatile char my_node_id = 0;                  // Eleito automaticamente entre os ESP32s ('A'..'Z')
static volatile bool p2p_inicial_pendente = false;
static bool peer_udp_iniciado = false;
static bool audio_udp_iniciado = false;
static uint64_t my_mac_id = 0;
uint32_t seq_num = 0;
static volatile int8_t runtime_gain_db = (int8_t)AUDIO_GAIN_DB;
static volatile float audio_gain_scale = 0.0f;
static volatile bool runtime_use_adpcm = (USE_ADPCM_DET5 != 0);
static volatile bool runtime_streaming_paused = false;
static volatile uint32_t led_blink_until_ms = 0;
static volatile bool force_status_tx = false;
static volatile bool pending_reboot = false;
static uint32_t pending_reboot_at_ms = 0;
static esp_mqtt_client_handle_t mqtt_client = nullptr;
static volatile bool mqtt_conectado = false;
static char mqtt_subscribed_node_id = 0;
static char mqtt_lwt_active_node_id = 0;
static QueueHandle_t mqtt_cmd_queue = nullptr;
static char mqtt_uri_buf[64] = {0};
static char mqtt_client_id_buf[40] = {0};
static char mqtt_lwt_topic_buf[48] = {0};
static char mqtt_lwt_msg_buf[72] = {0};
static i2s_chan_handle_t rx_chan_0 = nullptr; // I2S0 Master RX (M1 + M2)
static i2s_chan_handle_t rx_chan_1 = nullptr; // I2S1 Slave RX (M3)

// Buffers de leitura DMA (32-bit estéreo por frame: [Left, Right])
static int32_t buf_a[BLOCK_SAMPLES * 2]; // I2S0: M1 (Left) e M2 (Right)
static int32_t buf_b[BLOCK_SAMPLES * 2]; // I2S1: M3 (Left)

static_assert((BLOCK_SAMPLES % 2) == 0, "BLOCK_SAMPLES deve ser par para IMA-ADPCM DET5");
#define DET5_ADPCM_BYTES  (BLOCK_SAMPLES / 2)
#define DET5_PAYLOAD_BYTES (9 + 3 * DET5_ADPCM_BYTES)
#define DET4_PAYLOAD_BYTES (BLOCK_SAMPLES * 6)
#define AUDIO_HDR_BYTES    15

#define REMOTE_OP_PAUSE      1
#define REMOTE_OP_BLINK_LED  2
#define REMOTE_OP_SET_GAIN   3
#define REMOTE_OP_SET_CODEC  4
#define REMOTE_OP_REELECT_ID 5
#define REMOTE_OP_REBOOT     6

// Pacote estruturado para envio UDP / Serial Binário (DET5 ADPCM 4:1 ou DET4 PCM 16-bit)
#pragma pack(push, 1)
struct AdpcmChannelState {
    int16_t pred;
    uint8_t idx;
};

struct AudioPacket {
    uint8_t  magic[4];                      // Cabeçalho "DET5" (ADPCM) ou "DET4" (PCM)
    uint8_t  node_id;                       // ID do nó ('A'..'Z') resolvido entre os ESP32s
    uint32_t seq;                           // Número de sequência do pacote
    uint32_t sample_rate;                   // Taxa de amostragem (32000 Hz)
    uint16_t num_samples;                   // Número de amostras por canal
    union {
        struct {
            AdpcmChannelState state[3];             // Estados iniciais [M1, M2, M3] p/ pacote 100% autocontido
            uint8_t adpcm[3][DET5_ADPCM_BYTES];     // 4 bits/amostra por canal
        } det5;
        int16_t pcm[BLOCK_SAMPLES][3];              // Amostras 16-bit: [i][0]=M1, [i][1]=M2, [i][2]=M3
    } body;
};

struct FecPacket {
    uint8_t  magic[4];                      // Cabeçalho "FEC4"
    uint8_t  node_id;                       // ID do nó ('A'..'Z')
    uint8_t  inner_proto;                   // 0 = PCM DET4, 1 = IMA-ADPCM DET5
    uint8_t  group_len;                     // 4 pacotes por grupo
    uint32_t base_seq;                      // Primeiro seq do grupo (múltiplo de group_len)
    uint32_t sample_rate;                   // 32000 Hz
    uint16_t num_samples;                   // 240 amostras
    uint8_t  xor_payload[DET4_PAYLOAD_BYTES]; // XOR byte a byte (DET5 usa 369 B; DET4 usa 1440 B)
};

struct BsnkNackPacket {
    uint8_t  magic[4];                      // Cabeçalho "BSNK"
    uint8_t  node_id;                       // ID do nó destino ('A'..'Z')
    uint32_t seq_start;                     // Primeiro seq solicitado
    uint8_t  bitmap;                        // Bit k (0..7) => reenviar seq_start + k
};

struct PeerIdPacket {
    uint8_t  magic[4];                      // Cabeçalho "BSID"
    uint64_t mac;                           // MAC único do chip (ESP.getEfuseMac())
    uint8_t  claimed_id;                    // 'A'..'Z' ou 0 durante descoberta inicial
};

struct BscmCmdPacket {
    uint8_t  magic[4];                      // Cabeçalho "BSCM"
    uint8_t  target_id;                     // 'A'..'Z' ou '*' para todos os nós
    uint8_t  opcode;                        // REMOTE_OP_*
    int8_t   param;                         // Parâmetro assinado (dB, bool, tempo/100ms)
    uint8_t  flags;                         // bit 0x01: propagar via P2P UDP :5008
    uint32_t cmd_seq;                       // Sequência p/ deduplicação P2P/Servidor
};

struct BsstStatusPacket {
    uint8_t  magic[4];                      // Cabeçalho "BSST"
    uint8_t  node_id;                       // ID do nó ('A'..'Z')
    uint8_t  paused;                        // 1 se streaming de áudio pausado
    uint8_t  codec_adpcm;                   // 1 se DET5 ADPCM, 0 se DET4 PCM
    int8_t   gain_db;                       // Ganho atual em dB (-6..+18)
    int8_t   rssi_dbm;                      // RSSI Wi-Fi em dBm
    uint8_t  peers_count;                   // Quantidade de pares P2P ativos
    uint8_t  led_blinking;                  // 1 se LED de identificação está piscando
    uint8_t  reserved;                      // 0
};

struct BssrBeaconPacket {
    uint8_t  magic[4];                      // Cabeçalho "BSSR" (BackSense Server Beacon)
    uint16_t udp_port;                      // Porta UDP de áudio do servidor (padrão 5005)
    uint16_t mqtt_port;                     // Porta TCP do Broker MQTT (padrão 1883)
    uint16_t web_port;                      // Porta HTTP do painel Web (padrão 8080)
};
#pragma pack(pop)

static_assert(sizeof(AudioPacket) == (AUDIO_HDR_BYTES + DET4_PAYLOAD_BYTES), "Tamanho de AudioPacket invalido");
static_assert(sizeof(BscmCmdPacket) == 12, "BscmCmdPacket deve ter 12 bytes");
static_assert(sizeof(BsstStatusPacket) == 12, "BsstStatusPacket deve ter 12 bytes");
static_assert(sizeof(BssrBeaconPacket) == 10, "BssrBeaconPacket deve ter 10 bytes");

// Mantem funcoes somente apos todas as structs para o autoproto do Arduino IDE nao preceder os tipos
static const char* wifi_reason_str(uint8_t reason) {
    switch (reason) {
        case 2:
        case 3:
        case 202: return "AUTH_FAIL/senha";
        case 15:  return "HANDSHAKE_TIMEOUT/senha";
        case 201: return "NO_AP_FOUND/2.4GHz";
        case 203: return "ASSOC_FAIL";
        case 204: return "HANDSHAKE_TIMEOUT";
        case 205: return "CONNECTION_FAIL";
        default:  return "OUTRO";
    }
}

static inline size_t audio_packet_payload_bytes(const AudioPacket &pkt) {
    return (pkt.magic[3] == '5') ? DET5_PAYLOAD_BYTES : DET4_PAYLOAD_BYTES;
}

static inline size_t audio_packet_wire_bytes(const AudioPacket &pkt) {
    return AUDIO_HDR_BYTES + audio_packet_payload_bytes(pkt);
}

static inline size_t fec_packet_wire_bytes(const FecPacket &pkt) {
    return 17 + ((pkt.inner_proto == 1) ? DET5_PAYLOAD_BYTES : DET4_PAYLOAD_BYTES);
}

static AudioPacket* retx_ring = nullptr;
static uint32_t retx_ring_cap = 0;
static bool retx_valid[RETX_RING_LEN] = {false};
static FecPacket fec_pkt;
static uint8_t fec_count = 0;
static bool fec_has_group = false;

#define NACK_QUEUE_CAP 16
static uint32_t nack_req_seqs[NACK_QUEUE_CAP];
static uint8_t nack_q_head = 0;
static uint8_t nack_q_tail = 0;

#define MAX_PEERS 16
#define PEER_TIMEOUT_MS 6000UL
#define PEER_HEARTBEAT_MS 1000UL

struct PeerEntry {
    uint64_t mac;
    char     claimed_id;
    uint32_t last_seen_ms;
    bool     active;
};
static PeerEntry peer_table[MAX_PEERS];
static uint32_t last_peer_tx_ms = 0;

struct AudioQueueItem {
    AudioPacket pkt;
    float rms[3];
    int16_t peak[3];
};

static QueueHandle_t audio_queue = nullptr;

// Filtro passa-alta IIR de 1ª ordem (DC Blocker, fc ≈ 20 Hz adaptado ao SAMPLE_RATE).
// Aplicado com coeficientes idênticos nos 3 canais para preservar a relação de fase (TDOA).
struct DCBlocker {
    static constexpr float R = 1.0f - (2.0f * 3.14159265f * 20.0f / (float)SAMPLE_RATE);
    float x_prev = 0.0f;
    float y_prev = 0.0f;

    inline float process(float x) {
        float y = (x - x_prev) + (R * y_prev);
        x_prev = x;
        y_prev = y;
        return y;
    }
};

static DCBlocker dc_mics[3];

// Filtro IIR Biquad de 2ª ordem (Direct Form II Transposed para precisão numérica em float32).
// Aplicado com coeficientes idênticos em M1, M2 e M3 para não introduzir defasagem relativa (TDOA).
struct BiquadFilter {
    float b0 = 1.0f, b1 = 0.0f, b2 = 0.0f;
    float a1 = 0.0f, a2 = 0.0f;
    float z1 = 0.0f, z2 = 0.0f;

    void configButterworth(bool highpass, double fc, double fs, double q = 0.7071067811865475) {
        double w0 = 2.0 * M_PI * fc / fs;
        double cw = cos(w0);
        double sw = sin(w0);
        double alpha = sw / (2.0 * q);
        double a0 = 1.0 + alpha;
        double sign = highpass ? 1.0 : -1.0;
        double b_edge = (1.0 + sign * cw) * 0.5 / a0;
        b0 = (float)b_edge;
        b1 = (float)(-sign * (1.0 + sign * cw) / a0);
        b2 = (float)b_edge;
        a1 = (float)((-2.0 * cw) / a0);
        a2 = (float)((1.0 - alpha) / a0);
        z1 = 0.0f;
        z2 = 0.0f;
    }

    void configNotch(double f0, double fs, double q) {
        double w0 = 2.0 * M_PI * f0 / fs;
        double cw = cos(w0);
        double sw = sin(w0);
        double alpha = sw / (2.0 * q);
        double a0 = 1.0 + alpha;
        b0 = (float)(1.0 / a0);
        b1 = (float)((-2.0 * cw) / a0);
        b2 = (float)(1.0 / a0);
        a1 = (float)((-2.0 * cw) / a0);
        a2 = (float)((1.0 - alpha) / a0);
        z1 = 0.0f;
        z2 = 0.0f;
    }

    inline float process(float x) {
        float y = b0 * x + z1;
        z1 = b1 * x - a1 * y + z2;
        z2 = b2 * x - a2 * y;
        return y;
    }
};

static BiquadFilter hpf_mics[BIQUAD_STAGES][3];
static BiquadFilter lpf_mics[BIQUAD_STAGES][3];
static BiquadFilter notch_mics[3][NUM_NOTCHES];
static float bloco_dsp[3][BLOCK_SAMPLES];

// Cancelador síncrono adaptativo de modo comum travado no período do bloco (240 amostras = 133,33 Hz).
// Remove o transiente elétrico periódico da transmissão UDP Wi-Fi idêntico nos 3 canais sem destruir
// áudio acústico nem alterar a fase relativa entre os microfones (TDOA).
struct TxBurstCanceller {
    static constexpr uint32_t SYNC_WARMUP_BLOCKS = 90;    // ~0,675 s de convergência inicial com Wi-Fi ativo
    static constexpr float ALPHA_WARMUP = 0.06f;
    static constexpr float ALPHA_TRACK = 0.015f;
    static constexpr float FLOOR_MIN = 15.0f / 32767.0f;
    static constexpr float WARMUP_MAX_RMS = 2500.0f / 32767.0f;
    static constexpr float HUBER_CAP = 400.0f / 32767.0f;
    static constexpr float PROF_CLAMP = 1200.0f / 32767.0f;

    float sync_profile[BLOCK_SAMPLES] = {0.0f};
    float cm[BLOCK_SAMPLES] = {0.0f};
    float noise_floor = FLOOR_MIN;
    uint32_t blocks_seen = 0;

    void processBlock(float ch[3][BLOCK_SAMPLES]) {
        blocks_seen++;

        double sum_sq = 0.0;
        for (int i = 0; i < BLOCK_SAMPLES; i++) {
            float p = sync_profile[i];
            ch[0][i] -= p;
            ch[1][i] -= p;
            ch[2][i] -= p;

            float res = (ch[0][i] + ch[1][i] + ch[2][i]) * (1.0f / 3.0f);
            cm[i] = res;
            sum_sq += (double)res * res;
        }

        // Os 2 primeiros blocos antecedem o início efetivo dos disparos UDP na task de rede
        if (blocks_seen <= 2) {
            return;
        }

        float resid_rms = sqrtf((float)(sum_sq / (double)BLOCK_SAMPLES));
        float floor_ref = fmaxf(noise_floor, FLOOR_MIN);

        if (blocks_seen == 3) {
            noise_floor = fminf(resid_rms, WARMUP_MAX_RMS);
            floor_ref = fmaxf(noise_floor, FLOOR_MIN);
        } else if (resid_rms < noise_floor) {
            noise_floor = 0.94f * noise_floor + 0.06f * resid_rms;
        } else if (resid_rms <= 2.4f * floor_ref && resid_rms <= WARMUP_MAX_RMS) {
            noise_floor = 0.97f * noise_floor + 0.03f * resid_rms;
        }

        bool in_warmup = (blocks_seen <= SYNC_WARMUP_BLOCKS) && (resid_rms <= WARMUP_MAX_RMS);
        bool is_quiet = (resid_rms <= 2.0f * fmaxf(noise_floor, FLOOR_MIN)) && (resid_rms <= WARMUP_MAX_RMS);
        if (!in_warmup && !is_quiet) {
            return;
        }

        float alpha = in_warmup ? ALPHA_WARMUP : ALPHA_TRACK;
        double prof_sum = 0.0;
        for (int i = 0; i < BLOCK_SAMPLES; i++) {
            float step = cm[i];
            if (step > HUBER_CAP) step = HUBER_CAP;
            else if (step < -HUBER_CAP) step = -HUBER_CAP;
            sync_profile[i] += alpha * step;
            prof_sum += (double)sync_profile[i];
        }

        // Remove nível DC residual e limita excursão máxima por segurança
        float prof_mean = (float)(prof_sum / (double)BLOCK_SAMPLES);
        for (int i = 0; i < BLOCK_SAMPLES; i++) {
            float v = sync_profile[i] - prof_mean;
            if (v > PROF_CLAMP) v = PROF_CLAMP;
            else if (v < -PROF_CLAMP) v = -PROF_CLAMP;
            sync_profile[i] = v;
        }
    }
};

static TxBurstCanceller tx_canceller;

// Mantém região 100% linear até LIMITER_KNEE para preservar fase/forma de onda (TDOA)
// e aplica saturação C1 via tanh apenas nos picos próximos do teto.
static inline float aplicar_soft_limiter(float x) {
    float ax = fabsf(x);
    if (ax <= LIMITER_KNEE) {
        return x;
    }
    constexpr float headroom = 1.0f - LIMITER_KNEE;
    float excesso = ax - LIMITER_KNEE;
    float limitado = LIMITER_KNEE + headroom * tanhf(excesso / headroom);
    return (x >= 0.0f) ? limitado : -limitado;
}

// Extrai 24 bits reais, remove DC, aplica ganho, HPF 4ª ordem (180 Hz) e Notches Wi-Fi/rede.
static inline float processar_estagio_entrada(int32_t raw_i2s, int canal) {
    float x24 = (float)(raw_i2s >> 8);
    float y_dc = dc_mics[canal].process(x24);
    float y = y_dc * audio_gain_scale;
    for (int st = 0; st < BIQUAD_STAGES; st++) {
        y = hpf_mics[st][canal].process(y);
    }
    for (int k = 0; k < NUM_NOTCHES; k++) {
        y = notch_mics[canal][k].process(y);
    }
    return y;
}

// Aplica LPF 4ª ordem (7,2 kHz), Soft Limiter C1 e quantiza para int16_t sem clipping abrupto.
static inline int16_t processar_estagio_saida(float y, int canal) {
    for (int st = 0; st < BIQUAD_STAGES; st++) {
        y = lpf_mics[st][canal].process(y);
    }
    float out_norm = aplicar_soft_limiter(y);
    int32_t s = lroundf(out_norm * 32767.0f);
    if (s > 32767) return 32767;
    if (s < -32768) return -32768;
    return (int16_t)s;
}

// Aquece os filtros IIR no boot sem treinar o cancelador TX antes do início do tráfego UDP.
static inline void aquecer_amostra(int32_t raw_i2s, int canal) {
    float y = processar_estagio_entrada(raw_i2s, canal);
    (void)processar_estagio_saida(y, canal);
}

static inline void ler_bloco_bruto_i2s(size_t *out_a = nullptr, size_t *out_b = nullptr) {
    size_t bytes_read_a = 0;
    size_t bytes_read_b = 0;

    i2s_channel_read(rx_chan_0, buf_a, sizeof(buf_a), &bytes_read_a, 100);
    i2s_channel_read(rx_chan_1, buf_b, sizeof(buf_b), &bytes_read_b, 100);
    if (out_a) *out_a = bytes_read_a;
    if (out_b) *out_b = bytes_read_b;
}

// Para os canais, e religa Slave antes do Master para garantir borda 0 sincronizada
static void ressincronizar_i2s() {
    i2s_channel_disable(rx_chan_0);
    i2s_channel_disable(rx_chan_1);
    i2s_channel_enable(rx_chan_1);
    i2s_channel_enable(rx_chan_0);
}

static inline void atualizar_escala_ganho_db(int8_t db) {
    if (db < -6) db = -6;
    if (db > 18) db = 18;
    runtime_gain_db = db;
    audio_gain_scale = powf(10.0f, (float)db / 20.0f) / 8388608.0f;
}

void configurar_i2s_3_microfones() {
    // 1. Aloca I2S1 Slave RX e I2S0 Master RX ainda parados (estado REGISTERED -> READY)
    i2s_chan_config_t chan_cfg_slave = I2S_CHANNEL_DEFAULT_CONFIG(I2S_NUM_1, I2S_ROLE_SLAVE);
    chan_cfg_slave.dma_desc_num = 8;
    chan_cfg_slave.dma_frame_num = BLOCK_SAMPLES;
    ESP_ERROR_CHECK(i2s_new_channel(&chan_cfg_slave, nullptr, &rx_chan_1));

    i2s_chan_config_t chan_cfg_master = I2S_CHANNEL_DEFAULT_CONFIG(I2S_NUM_0, I2S_ROLE_MASTER);
    chan_cfg_master.dma_desc_num = 8;
    chan_cfg_master.dma_frame_num = BLOCK_SAMPLES;
    ESP_ERROR_CHECK(i2s_new_channel(&chan_cfg_master, nullptr, &rx_chan_0));

    // 2. Inicializa modo I2S Philips 32-bit estéreo em ambos antes de ligar qualquer clock
    i2s_std_config_t std_cfg_slave = {
        .clk_cfg  = I2S_STD_CLK_DEFAULT_CONFIG(SAMPLE_RATE),
        .slot_cfg = I2S_STD_PHILIPS_SLOT_DEFAULT_CONFIG(I2S_DATA_BIT_WIDTH_32BIT, I2S_SLOT_MODE_STEREO),
        .gpio_cfg = {
            .mclk = I2S_GPIO_UNUSED,
            .bclk = (gpio_num_t)PIN_I2S_BCLK,
            .ws   = (gpio_num_t)PIN_I2S_WS,
            .dout = I2S_GPIO_UNUSED,
            .din  = (gpio_num_t)PIN_I2S_DATA_B,
            .invert_flags = { .mclk_inv = false, .bclk_inv = false, .ws_inv = false },
        },
    };
    ESP_ERROR_CHECK(i2s_channel_init_std_mode(rx_chan_1, &std_cfg_slave));

    i2s_std_config_t std_cfg_master = std_cfg_slave;
    std_cfg_master.gpio_cfg.din = (gpio_num_t)PIN_I2S_DATA_A;
    ESP_ERROR_CHECK(i2s_channel_init_std_mode(rx_chan_0, &std_cfg_master));

    // 3. Roteamento interno na GPIO Matrix do ESP32-S3 com clocks ainda parados:
    // Permite que GPIO4 (BCLK) e GPIO5 (WS) sejam SAÍDA do I2S0 (Master)
    // e simultaneamente ENTRADA para o I2S1 (Slave) no mesmo pino físico!
    gpio_set_direction((gpio_num_t)PIN_I2S_BCLK, GPIO_MODE_INPUT_OUTPUT);
    esp_rom_gpio_connect_out_signal(PIN_I2S_BCLK, I2S0I_BCK_OUT_IDX, false, false);
    esp_rom_gpio_connect_in_signal(PIN_I2S_BCLK, I2S1I_BCK_IN_IDX, false);

    gpio_set_direction((gpio_num_t)PIN_I2S_WS, GPIO_MODE_INPUT_OUTPUT);
    esp_rom_gpio_connect_out_signal(PIN_I2S_WS, I2S0I_WS_OUT_IDX, false, false);
    esp_rom_gpio_connect_in_signal(PIN_I2S_WS, I2S1I_WS_IN_IDX, false);

    // 4. Configura filtros idênticos nos 3 canais e liga Slave antes do Master
    atualizar_escala_ganho_db((int8_t)AUDIO_GAIN_DB);
    for (int c = 0; c < 3; c++) {
        for (int st = 0; st < BIQUAD_STAGES; st++) {
            hpf_mics[st][c].configButterworth(true, HPF_CUTOFF_HZ, SAMPLE_RATE, BUTTERWORTH_4_QS[st]);
            lpf_mics[st][c].configButterworth(false, LPF_CUTOFF_HZ, SAMPLE_RATE, BUTTERWORTH_4_QS[st]);
        }
        for (int k = 0; k < NUM_NOTCHES; k++) {
            notch_mics[c][k].configNotch(NOTCH_SPECS[k].freq_hz, SAMPLE_RATE, NOTCH_SPECS[k].q);
        }
    }
    ESP_ERROR_CHECK(i2s_channel_enable(rx_chan_1));
    ESP_ERROR_CHECK(i2s_channel_enable(rx_chan_0));

    // 5. Descarta ~510 ms iniciais (wake-up do INMP441 + acomodação do DC Blocker e Biquads)
    for (int blk = 0; blk < WARMUP_BLOCKS; blk++) {
        ler_bloco_bruto_i2s();
        for (int i = 0; i < BLOCK_SAMPLES; i++) {
            aquecer_amostra(buf_a[i * 2 + 0], 0);
            aquecer_amostra(buf_a[i * 2 + 1], 1);
            aquecer_amostra(buf_b[i * 2 + 0], 2);
        }
    }
}

static const int8_t IMA_INDEX_TABLE[16] = {
    -1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8
};
static const int32_t IMA_STEP_TABLE[89] = {
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45,
    50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230,
    253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963,
    1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327,
    3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442,
    11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767
};

static inline uint8_t ima_encode_sample(int16_t s, int32_t &predictor, int32_t &index) {
    int32_t step = IMA_STEP_TABLE[index];
    int32_t diff = (int32_t)s - predictor;
    uint8_t nibble = 0;
    if (diff < 0) {
        nibble |= 8;
        diff = -diff;
    }
    int32_t vpdiff = step >> 3;
    if (diff >= step) {
        nibble |= 4;
        diff -= step;
        vpdiff += step;
    }
    if (diff >= (step >> 1)) {
        nibble |= 2;
        diff -= (step >> 1);
        vpdiff += (step >> 1);
    }
    if (diff >= (step >> 2)) {
        nibble |= 1;
        vpdiff += (step >> 2);
    }
    if (nibble & 8) predictor -= vpdiff;
    else            predictor += vpdiff;
    if (predictor > 32767)  predictor = 32767;
    if (predictor < -32768) predictor = -32768;
    index += IMA_INDEX_TABLE[nibble & 0x0f];
    if (index < 0)  index = 0;
    if (index > 88) index = 88;
    return nibble;
}

static int16_t adpcm_blk_pcm[3][BLOCK_SAMPLES];
static int32_t adpcm_pred[3] = {0, 0, 0};
static int32_t adpcm_idx[3]  = {0, 0, 0};

// Task de captura I2S e DSP em tempo real (Core 1, alta prioridade): nunca bloqueia em rede
void task_audio_i2s(void *param) {
    // Buffer único estático fora da pilha FreeRTOS para evitar estouro de stack (~1,5 KB/bloco)
    static AudioQueueItem item;
    static AudioQueueItem descarte;
    memset(&item, 0, sizeof(item));
    item.pkt.magic[0] = 'D';
    item.pkt.magic[1] = 'E';
    item.pkt.magic[2] = 'T';
    item.pkt.magic[3] = runtime_use_adpcm ? '5' : '4';
    item.pkt.node_id = 'A';
    item.pkt.sample_rate = SAMPLE_RATE;
    item.pkt.num_samples = BLOCK_SAMPLES;

    uint8_t falhas_slave = 0;
    bool prev_adpcm = runtime_use_adpcm;

    while (true) {
        size_t bytes_a = 0, bytes_b = 0;
        ler_bloco_bruto_i2s(&bytes_a, &bytes_b);

        if (bytes_a < sizeof(buf_a)) {
            continue;
        }
        if (bytes_b < sizeof(buf_b)) {
            falhas_slave++;
            if (falhas_slave >= 3) {
                ressincronizar_i2s();
                falhas_slave = 0;
            }
            continue;
        }
        falhas_slave = 0;

        double sum_sq[3] = {0.0, 0.0, 0.0};
        int16_t peak[3] = {0, 0, 0};

        for (int i = 0; i < BLOCK_SAMPLES; i++) {
            bloco_dsp[0][i] = processar_estagio_entrada(buf_a[i * 2 + 0], 0); // M1 Topo
            bloco_dsp[1][i] = processar_estagio_entrada(buf_a[i * 2 + 1], 1); // M2 Direita
            bloco_dsp[2][i] = processar_estagio_entrada(buf_b[i * 2 + 0], 2); // M3 Esquerda
        }

        tx_canceller.processBlock(bloco_dsp);

        bool usar_adpcm = runtime_use_adpcm;
        if (usar_adpcm != prev_adpcm) {
            if (usar_adpcm) {
                for (int c = 0; c < 3; c++) {
                    adpcm_pred[c] = 0;
                    adpcm_idx[c] = 0;
                }
            }
            prev_adpcm = usar_adpcm;
        }
        item.pkt.magic[3] = usar_adpcm ? '5' : '4';

        for (int i = 0; i < BLOCK_SAMPLES; i++) {
            for (int c = 0; c < 3; c++) {
                int16_t s = processar_estagio_saida(bloco_dsp[c][i], c);
                adpcm_blk_pcm[c][i] = s;
                if (!usar_adpcm) {
                    item.pkt.body.pcm[i][c] = s;
                }
                sum_sq[c] += (double)s * s;
                int32_t amp = abs((int32_t)s);
                if (amp > 32767) amp = 32767;
                if (amp > peak[c]) peak[c] = (int16_t)amp;
            }
        }

        // Quando streaming estiver pausado remotamente, mantemos DMA/filtros sincronizados sem emitir pacotes
        if (runtime_streaming_paused) {
            continue;
        }

        if (usar_adpcm) {
            for (int c = 0; c < 3; c++) {
                item.pkt.body.det5.state[c].pred = (int16_t)adpcm_pred[c];
                item.pkt.body.det5.state[c].idx  = (uint8_t)adpcm_idx[c];
                for (int i = 0; i < BLOCK_SAMPLES; i += 2) {
                    uint8_t n0 = ima_encode_sample(adpcm_blk_pcm[c][i],     adpcm_pred[c], adpcm_idx[c]);
                    uint8_t n1 = ima_encode_sample(adpcm_blk_pcm[c][i + 1], adpcm_pred[c], adpcm_idx[c]);
                    item.pkt.body.det5.adpcm[c][i >> 1] = (n0 & 0x0f) | ((n1 & 0x0f) << 4);
                }
            }
        }

        for (int c = 0; c < 3; c++) {
            item.rms[c] = sqrtf((float)(sum_sq[c] / BLOCK_SAMPLES));
            item.peak[c] = peak[c];
        }
        item.pkt.seq = seq_num++;

        // Enfileira sem bloquear o DMA I2S; descarta o bloco mais antigo se a rede travar (>160 ms)
        if (xQueueSend(audio_queue, &item, 0) != pdTRUE) {
            xQueueReceive(audio_queue, &descarte, 0);
            xQueueSend(audio_queue, &item, 0);
        }
    }
}

static uint8_t contar_pares_ativos_p2p() {
    uint8_t n = 0;
    for (int i = 0; i < MAX_PEERS; i++) {
        if (peer_table[i].active) n++;
    }
    return n;
}

static inline void set_led_rgb_status(uint8_t r, uint8_t g, uint8_t b) {
#if defined(ESP_ARDUINO_VERSION_MAJOR) && (ESP_ARDUINO_VERSION_MAJOR >= 3)
    rgbLedWrite(RGB_BUILTIN, r, g, b);
#else
    neopixelWrite(RGB_BUILTIN, r, g, b);
#endif
}

static void atualizar_led_rgb_status() {
    static uint32_t ultimo_led_ms = 0;
    static uint32_t ultima_cor_hash = 0UL;
    uint32_t agora = millis();
    if ((agora - ultimo_led_ms) < 80UL) return;
    ultimo_led_ms = agora;

    uint8_t r = 0, g = 0, b = 0;
    if ((int32_t)(led_blink_until_ms - agora) > 0 && ((agora / 120UL) & 1UL) == 0UL) {
        r = 0; g = 140; b = 255;
    }

    uint32_t cor_hash = ((uint32_t)r << 16) | ((uint32_t)g << 8) | (uint32_t)b;
    if (cor_hash != ultima_cor_hash) {
        ultima_cor_hash = cor_hash;
        set_led_rgb_status(r, g, b);
    }
}

static void enviar_status_bsst(uint8_t cur_node_id) {
    if (!wifi_conectado || !audio_udp_iniciado || !server_discovered || runtime_server_ip[0] == '\0') return;
    BsstStatusPacket st;
    st.magic[0] = 'B';
    st.magic[1] = 'S';
    st.magic[2] = 'S';
    st.magic[3] = 'T';
    st.node_id = cur_node_id;
    st.paused = runtime_streaming_paused ? 1 : 0;
    st.codec_adpcm = runtime_use_adpcm ? 1 : 0;
    st.gain_db = runtime_gain_db;
    int rssi = WiFi.RSSI();
    if (rssi < -127) rssi = -127;
    if (rssi > 0) rssi = 0;
    st.rssi_dbm = (int8_t)rssi;
    st.peers_count = contar_pares_ativos_p2p();
    st.led_blinking = ((int32_t)(led_blink_until_ms - millis()) > 0) ? 1 : 0;
    st.reserved = 0;

    udp.beginPacket(runtime_server_ip, runtime_server_port);
    udp.write((const uint8_t*)&st, sizeof(st));
    udp.endPacket();
}

static void enviar_comando_bscm_p2p(uint8_t target_id, uint8_t opcode, int8_t param, uint8_t flags, uint32_t cmd_seq) {
    if (!wifi_conectado || !peer_udp_iniciado) return;
    BscmCmdPacket pkt;
    pkt.magic[0] = 'B';
    pkt.magic[1] = 'S';
    pkt.magic[2] = 'C';
    pkt.magic[3] = 'M';
    pkt.target_id = target_id;
    pkt.opcode = opcode;
    pkt.param = param;
    pkt.flags = flags;
    pkt.cmd_seq = cmd_seq;

    IPAddress bcast((uint32_t)WiFi.localIP() | ~(uint32_t)WiFi.subnetMask());
    peer_udp.beginPacket(bcast, ID_DISCOVERY_PORT);
    peer_udp.write((const uint8_t*)&pkt, sizeof(pkt));
    peer_udp.endPacket();
}

#define CMD_DEDUP_CAP 16
static uint32_t cmd_dedup_seqs[CMD_DEDUP_CAP] = {0};
static uint8_t cmd_dedup_idx = 0;

static bool cmd_seq_ja_visto(uint32_t seq) {
    if (seq == 0) return false;
    for (int i = 0; i < CMD_DEDUP_CAP; i++) {
        if (cmd_dedup_seqs[i] == seq) return true;
    }
    cmd_dedup_seqs[cmd_dedup_idx] = seq;
    cmd_dedup_idx = (cmd_dedup_idx + 1) % CMD_DEDUP_CAP;
    return false;
}

static void enviar_anuncio_p2p();

static void aplicar_comando_bscm(const BscmCmdPacket &cmd, uint8_t cur_node_id, bool origem_p2p) {
    if (cmd.magic[0] != 'B' || cmd.magic[1] != 'S' || cmd.magic[2] != 'C' || cmd.magic[3] != 'M') {
        return;
    }
    if (cmd_seq_ja_visto(cmd.cmd_seq)) {
        return;
    }

    if ((cmd.flags & 0x01) != 0) {
        enviar_comando_bscm_p2p(cmd.target_id, cmd.opcode, cmd.param, 0x00, cmd.cmd_seq);
    }

    bool para_mim = (cmd.target_id == '*' || cmd.target_id == 0 || cmd.target_id == cur_node_id);
    if (!para_mim) {
        return;
    }

    switch (cmd.opcode) {
        case REMOTE_OP_PAUSE:
            runtime_streaming_paused = (cmd.param != 0);
            Serial.printf("[CTRL-%s] Streaming %s\n", origem_p2p ? "P2P" : "SRV",
                          runtime_streaming_paused ? "PAUSADO" : "RETOMADO");
            break;
        case REMOTE_OP_BLINK_LED: {
            uint32_t dur_ms = (cmd.param > 0) ? ((uint32_t)cmd.param * 100UL) : 3000UL;
            if (dur_ms > 15000UL) dur_ms = 15000UL;
            led_blink_until_ms = millis() + dur_ms;
            Serial.printf("[CTRL-%s] Piscando LED por %lu ms\n", origem_p2p ? "P2P" : "SRV",
                          (unsigned long)dur_ms);
            break;
        }
        case REMOTE_OP_SET_GAIN:
            atualizar_escala_ganho_db(cmd.param);
            Serial.printf("[CTRL-%s] Ganho ajustado para %d dB\n", origem_p2p ? "P2P" : "SRV",
                          (int)runtime_gain_db);
            break;
        case REMOTE_OP_SET_CODEC:
            runtime_use_adpcm = (cmd.param != 0);
            Serial.printf("[CTRL-%s] Codec alterado para %s\n", origem_p2p ? "P2P" : "SRV",
                          runtime_use_adpcm ? "DET5 (IMA-ADPCM)" : "DET4 (PCM 16-bit)");
            break;
        case REMOTE_OP_REELECT_ID:
            my_node_id = 0;
            enviar_anuncio_p2p();
            Serial.printf("[CTRL-%s] Reeleicao P2P iniciada\n", origem_p2p ? "P2P" : "SRV");
            break;
        case REMOTE_OP_REBOOT:
            pending_reboot = true;
            pending_reboot_at_ms = millis() + 250UL;
            Serial.printf("[CTRL-%s] Reboot agendado...\n", origem_p2p ? "P2P" : "SRV");
            break;
        default:
            return;
    }
    force_status_tx = true;
}

static bool extrair_campo_json_str(const char *json, const char *chave, char *dst, size_t dst_cap) {
    char padrao[32];
    snprintf(padrao, sizeof(padrao), "\"%s\"", chave);
    const char *p = strstr(json, padrao);
    if (!p) return false;
    p += strlen(padrao);
    while (*p && (*p == ' ' || *p == '\t' || *p == ':')) p++;
    if (*p != '"') return false;
    p++;
    size_t idx = 0;
    while (*p && *p != '"' && idx + 1 < dst_cap) {
        dst[idx++] = (char)tolower((unsigned char)*p);
        p++;
    }
    dst[idx] = '\0';
    return idx > 0;
}

static bool extrair_campo_json_long(const char *json, const char *chave, long *out_val) {
    char padrao[32];
    snprintf(padrao, sizeof(padrao), "\"%s\"", chave);
    const char *p = strstr(json, padrao);
    if (!p) return false;
    p += strlen(padrao);
    while (*p && (*p == ' ' || *p == '\t' || *p == ':')) p++;
    if (!*p || (!isdigit((unsigned char)*p) && *p != '-' && *p != '+')) return false;
    *out_val = strtol(p, nullptr, 10);
    return true;
}

static bool parse_mqtt_payload_to_bscm(const char *topic, const char *data, BscmCmdPacket &out_cmd) {
    char act[32] = {0};
    long val = 0;
    unsigned long cmd_seq = 0;

    const char *trim = data;
    while (*trim && (*trim == ' ' || *trim == '\t' || *trim == '\r' || *trim == '\n')) trim++;
    if (*trim == '{') {
        if (!extrair_campo_json_str(trim, "action", act, sizeof(act))) return false;
        extrair_campo_json_long(trim, "value", &val);
        long seq_tmp = 0;
        if (extrair_campo_json_long(trim, "cmd_seq", &seq_tmp) && seq_tmp > 0) {
            cmd_seq = (unsigned long)seq_tmp;
        }
    } else {
        size_t i = 0;
        while (trim[i] && trim[i] != ' ' && trim[i] != '\r' && trim[i] != '\n' && i + 1 < sizeof(act)) {
            act[i] = (char)tolower((unsigned char)trim[i]);
            i++;
        }
        act[i] = '\0';
    }

    uint8_t opcode = 0;
    int8_t param = 0;
    if (strcmp(act, "pause") == 0) {
        opcode = REMOTE_OP_PAUSE; param = 1;
    } else if (strcmp(act, "resume") == 0) {
        opcode = REMOTE_OP_PAUSE; param = 0;
    } else if (strcmp(act, "p2p_sync_pause") == 0) {
        opcode = REMOTE_OP_PAUSE; param = (val != 0) ? 1 : 0;
    } else if (strcmp(act, "blink") == 0 || strcmp(act, "p2p_sync_blink") == 0) {
        opcode = REMOTE_OP_BLINK_LED;
        long d = (val <= 0) ? 30 : val;
        if (d > 120) d = 120;
        param = (int8_t)d;
    } else if (strcmp(act, "set_gain") == 0) {
        opcode = REMOTE_OP_SET_GAIN;
        if (val < -6) val = -6;
        if (val > 18) val = 18;
        param = (int8_t)val;
    } else if (strcmp(act, "set_codec") == 0) {
        opcode = REMOTE_OP_SET_CODEC; param = (val != 0) ? 1 : 0;
    } else if (strcmp(act, "det5") == 0) {
        opcode = REMOTE_OP_SET_CODEC; param = 1;
    } else if (strcmp(act, "det4") == 0) {
        opcode = REMOTE_OP_SET_CODEC; param = 0;
    } else if (strcmp(act, "reelect") == 0) {
        opcode = REMOTE_OP_REELECT_ID; param = 0;
    } else if (strcmp(act, "reboot") == 0) {
        opcode = REMOTE_OP_REBOOT; param = 0;
    } else {
        return false;
    }

    uint8_t target = '*';
    if (topic && strncmp(topic, "backsense/nodes/", 16) == 0) {
        char sub = topic[16];
        if (isalpha((unsigned char)sub) && topic[17] == '/') {
            target = (uint8_t)toupper((unsigned char)sub);
        }
    }

    out_cmd.magic[0] = 'B';
    out_cmd.magic[1] = 'S';
    out_cmd.magic[2] = 'C';
    out_cmd.magic[3] = 'M';
    out_cmd.target_id = target;
    out_cmd.opcode = opcode;
    out_cmd.param = param;
    out_cmd.flags = 0;
    out_cmd.cmd_seq = (uint32_t)cmd_seq;
    return true;
}

static void mqtt_assinar_e_publicar_id(char nid) {
#if ENABLE_MQTT_CLIENT
    if (!mqtt_conectado || mqtt_client == nullptr) return;
    if (nid < 'A' || nid > 'Z') nid = 'A';
    if (mqtt_subscribed_node_id != 0 && mqtt_subscribed_node_id != nid) {
        char old_topic[48];
        snprintf(old_topic, sizeof(old_topic), "backsense/nodes/%c/cmd", tolower((unsigned char)mqtt_subscribed_node_id));
        esp_mqtt_client_unsubscribe(mqtt_client, old_topic);
    }
    mqtt_subscribed_node_id = nid;

    char topic_cmd[48];
    snprintf(topic_cmd, sizeof(topic_cmd), "backsense/nodes/%c/cmd", tolower((unsigned char)nid));
    esp_mqtt_client_subscribe_single(mqtt_client, topic_cmd, 1);
    esp_mqtt_client_subscribe_single(mqtt_client, "backsense/nodes/all/cmd", 1);
    esp_mqtt_client_subscribe_single(mqtt_client, "backsense/p2p/cmd", 1);
#else
    (void)nid;
#endif
}

static void mqtt_publicar_status(uint8_t cur_node_id) {
#if ENABLE_MQTT_CLIENT
    if (!mqtt_conectado || mqtt_client == nullptr) return;
    char cid = (cur_node_id >= 'A' && cur_node_id <= 'Z') ? (char)cur_node_id : 'A';
    char topic[48];
    char payload[180];
    snprintf(topic, sizeof(topic), "backsense/nodes/%c/status", tolower((unsigned char)cid));
    int rssi = WiFi.RSSI();
    if (rssi < -127) rssi = -127;
    if (rssi > 0) rssi = 0;
    snprintf(
        payload,
        sizeof(payload),
        "{\"node_id\":\"Nó %c\",\"online\":true,\"paused\":%s,\"codec\":\"%s\",\"gain_db\":%d,\"rssi\":%d,\"peers\":%u,\"led\":%s}",
        cid,
        runtime_streaming_paused ? "true" : "false",
        runtime_use_adpcm ? "DET5" : "DET4",
        (int)runtime_gain_db,
        rssi,
        (unsigned)contar_pares_ativos_p2p(),
        ((int32_t)(led_blink_until_ms - millis()) > 0) ? "true" : "false"
    );
    esp_mqtt_client_enqueue(mqtt_client, topic, payload, 0, 0, 1, true);
#else
    (void)cur_node_id;
#endif
}

static void mqtt_publicar_p2p_cmd(const char *action, int value, uint32_t cmd_seq) {
#if ENABLE_MQTT_CLIENT
    if (!mqtt_conectado || mqtt_client == nullptr) return;
    char payload[128];
    snprintf(payload, sizeof(payload),
             "{\"action\":\"%s\",\"value\":%d,\"cmd_seq\":%lu}",
             action, value, (unsigned long)cmd_seq);
    esp_mqtt_client_enqueue(mqtt_client, "backsense/p2p/cmd", payload, 0, 1, 0, true);
#else
    (void)action; (void)value; (void)cmd_seq;
#endif
}

static void mqtt_event_handler(void *handler_args, esp_event_base_t base, int32_t event_id, void *event_data) {
    (void)handler_args;
    (void)base;
    esp_mqtt_event_handle_t event = (esp_mqtt_event_handle_t)event_data;
    switch ((esp_mqtt_event_id_t)event_id) {
        case MQTT_EVENT_CONNECTED: {
            mqtt_conectado = true;
            mqtt_subscribed_node_id = 0;
            char nid = (my_node_id >= 'A' && my_node_id <= 'Z') ? my_node_id : 'A';
            mqtt_assinar_e_publicar_id(nid);
            mqtt_publicar_status((uint8_t)nid);
            Serial.printf("[MQTT] Conectado ao broker %s (No %c)\n", mqtt_uri_buf, nid);
            break;
        }
        case MQTT_EVENT_DISCONNECTED:
            mqtt_conectado = false;
            mqtt_subscribed_node_id = 0;
            break;
        case MQTT_EVENT_DATA: {
            if (event->topic_len <= 0 || event->data_len <= 0 || mqtt_cmd_queue == nullptr) break;
            char topic_buf[64];
            char data_buf[192];
            int tlen = (event->topic_len < (int)sizeof(topic_buf) - 1) ? event->topic_len : ((int)sizeof(topic_buf) - 1);
            int dlen = (event->data_len < (int)sizeof(data_buf) - 1) ? event->data_len : ((int)sizeof(data_buf) - 1);
            memcpy(topic_buf, event->topic, tlen);
            topic_buf[tlen] = '\0';
            memcpy(data_buf, event->data, dlen);
            data_buf[dlen] = '\0';

            BscmCmdPacket cmd;
            if (parse_mqtt_payload_to_bscm(topic_buf, data_buf, cmd)) {
                xQueueSend(mqtt_cmd_queue, &cmd, 0);
            }
            break;
        }
        default:
            break;
    }
}

static void mqtt_publicar_offline(char old_nid) {
#if ENABLE_MQTT_CLIENT
    if (!mqtt_conectado || mqtt_client == nullptr) return;
    if (old_nid < 'A' || old_nid > 'Z') return;
    char topic_st[48];
    char topic_lwt[48];
    char payload[72];
    char lower = (char)tolower((unsigned char)old_nid);
    snprintf(topic_st, sizeof(topic_st), "backsense/nodes/%c/status", lower);
    snprintf(topic_lwt, sizeof(topic_lwt), "backsense/nodes/%c/lwt", lower);
    snprintf(payload, sizeof(payload), "{\"node_id\":\"Nó %c\",\"online\":false}", old_nid);
    esp_mqtt_client_enqueue(mqtt_client, topic_st, payload, 0, 1, 1, true);
    esp_mqtt_client_enqueue(mqtt_client, topic_lwt, payload, 0, 1, 1, true);
#else
    (void)old_nid;
#endif
}

static void iniciar_mqtt_cliente() {
#if ENABLE_MQTT_CLIENT
    if (mqtt_client != nullptr || !wifi_conectado || !server_discovered || runtime_server_ip[0] == '\0') return;
    char nid = (my_node_id >= 'A' && my_node_id <= 'Z') ? my_node_id : 'A';
    snprintf(mqtt_uri_buf, sizeof(mqtt_uri_buf), "mqtt://%s:%u", runtime_server_ip, (unsigned)runtime_mqtt_port);
    snprintf(mqtt_client_id_buf, sizeof(mqtt_client_id_buf), "backsense-esp-%c-%04X",
             nid, (unsigned)(my_mac_id & 0xFFFFULL));
    snprintf(mqtt_lwt_topic_buf, sizeof(mqtt_lwt_topic_buf), "backsense/nodes/%c/lwt",
             tolower((unsigned char)nid));
    snprintf(mqtt_lwt_msg_buf, sizeof(mqtt_lwt_msg_buf), "{\"node_id\":\"Nó %c\",\"online\":false}", nid);

    esp_mqtt_client_config_t cfg = {};
    cfg.broker.address.uri = mqtt_uri_buf;
    cfg.credentials.client_id = mqtt_client_id_buf;
    cfg.session.keepalive = 15;
    cfg.session.last_will.topic = mqtt_lwt_topic_buf;
    cfg.session.last_will.msg = mqtt_lwt_msg_buf;
    cfg.session.last_will.msg_len = (int)strlen(mqtt_lwt_msg_buf);
    cfg.session.last_will.qos = 1;
    cfg.session.last_will.retain = 1;
    cfg.network.reconnect_timeout_ms = 3000;
    cfg.network.timeout_ms = 5000;
    cfg.task.priority = 3;
    cfg.task.stack_size = 4096;

    mqtt_client = esp_mqtt_client_init(&cfg);
    if (mqtt_client != nullptr) {
        mqtt_lwt_active_node_id = nid;
        esp_mqtt_client_register_event(mqtt_client, MQTT_EVENT_ANY, mqtt_event_handler, nullptr);
        esp_mqtt_client_start(mqtt_client);
        Serial.printf("[MQTT] Cliente iniciado para %s (ID=%s)\n", mqtt_uri_buf, mqtt_client_id_buf);
    }
#endif
}

static void mqtt_reiniciar_para_novo_id(char old_nid) {
#if ENABLE_MQTT_CLIENT
    if (mqtt_client == nullptr) return;
    if (mqtt_conectado && old_nid >= 'A' && old_nid <= 'Z') {
        mqtt_publicar_offline(old_nid);
        char old_cmd[48];
        snprintf(old_cmd, sizeof(old_cmd), "backsense/nodes/%c/cmd", tolower((unsigned char)old_nid));
        esp_mqtt_client_unsubscribe(mqtt_client, old_cmd);
        vTaskDelay(pdMS_TO_TICKS(60));
    }
    esp_mqtt_client_stop(mqtt_client);
    esp_mqtt_client_destroy(mqtt_client);
    mqtt_client = nullptr;
    mqtt_conectado = false;
    mqtt_subscribed_node_id = 0;
    mqtt_lwt_active_node_id = 0;
#else
    (void)old_nid;
#endif
}

static void atualizar_botao_boot_p2p(uint8_t cur_node_id) {
    static bool btn_estavel_pressionado = false;
    static bool ultimo_bruto = false;
    static uint32_t ultima_borda_ms = 0;
    static uint32_t inicio_press_ms = 0;
    static bool acao_longa_disparada = false;
    static uint32_t local_p2p_seq = 1;

    uint32_t agora = millis();
    bool bruto = (digitalRead(PIN_BOOT_BUTTON) == LOW);
    if (bruto != ultimo_bruto) {
        ultimo_bruto = bruto;
        ultima_borda_ms = agora;
    }
    if ((agora - ultima_borda_ms) < 40UL) {
        return;
    }

    if (bruto && !btn_estavel_pressionado) {
        btn_estavel_pressionado = true;
        inicio_press_ms = agora;
        acao_longa_disparada = false;
    } else if (bruto && btn_estavel_pressionado && !acao_longa_disparada && (agora - inicio_press_ms) >= 1200UL) {
        acao_longa_disparada = true;
        int8_t novo_pause = runtime_streaming_paused ? 0 : 1;
        uint32_t seq = ((uint32_t)(my_mac_id & 0xFFFFUL) << 16) ^ ((agora + local_p2p_seq++) & 0xFFFFUL);
        BscmCmdPacket pkt = { {'B','S','C','M'}, '*', REMOTE_OP_PAUSE, novo_pause, 0, seq };
        enviar_comando_bscm_p2p('*', REMOTE_OP_PAUSE, novo_pause, 0, seq);
        mqtt_publicar_p2p_cmd("p2p_sync_pause", (int)novo_pause, seq);
        aplicar_comando_bscm(pkt, cur_node_id, true);
    } else if (!bruto && btn_estavel_pressionado) {
        btn_estavel_pressionado = false;
        if (!acao_longa_disparada && (agora - inicio_press_ms) >= 40UL) {
            uint32_t seq = ((uint32_t)(my_mac_id & 0xFFFFUL) << 16) ^ ((agora + local_p2p_seq++) & 0xFFFFUL);
            BscmCmdPacket pkt = { {'B','S','C','M'}, '*', REMOTE_OP_BLINK_LED, 30, 0, seq };
            enviar_comando_bscm_p2p('*', REMOTE_OP_BLINK_LED, 30, 0, seq);
            mqtt_publicar_p2p_cmd("p2p_sync_blink", 30, seq);
            aplicar_comando_bscm(pkt, cur_node_id, true);
        }
    }
}

// Eleição P2P de ID ('A'..'Z') entre ESP32s via UDP Broadcast (sem depender do servidor)
static void enviar_anuncio_p2p() {
    if (!wifi_conectado || !peer_udp_iniciado) return;
    PeerIdPacket pkt;
    pkt.magic[0] = 'B';
    pkt.magic[1] = 'S';
    pkt.magic[2] = 'I';
    pkt.magic[3] = 'D';
    pkt.mac = my_mac_id;
    pkt.claimed_id = (uint8_t)my_node_id;

    IPAddress bcast((uint32_t)WiFi.localIP() | ~(uint32_t)WiFi.subnetMask());
    peer_udp.beginPacket(bcast, ID_DISCOVERY_PORT);
    peer_udp.write((const uint8_t*)&pkt, sizeof(pkt));
    peer_udp.endPacket();
    last_peer_tx_ms = millis();
}

static void atualizar_eleicao_id(bool permitir_assumir) {
    uint32_t agora = millis();
    int pares_ativos = 0;

    for (int i = 0; i < MAX_PEERS; i++) {
        if (peer_table[i].active) {
            if ((agora - peer_table[i].last_seen_ms) > PEER_TIMEOUT_MS) {
                peer_table[i].active = false;
            } else {
                pares_ativos++;
            }
        }
    }

    // Desempate determinístico: se outro ESP32 com MAC menor já reivindica nosso ID, cedemos
    if (my_node_id != 0) {
        for (int i = 0; i < MAX_PEERS; i++) {
            if (peer_table[i].active &&
                peer_table[i].claimed_id == my_node_id &&
                peer_table[i].mac < my_mac_id) {
                my_node_id = 0;
                break;
            }
        }
    }

    if (my_node_id == 0 && permitir_assumir) {
        // Rank entre pares ainda indecisos (claimed_id == 0) evita colisão no boot simultâneo
        int rank_indeciso = 0;
        for (int i = 0; i < MAX_PEERS; i++) {
            if (peer_table[i].active &&
                peer_table[i].claimed_id == 0 &&
                peer_table[i].mac < my_mac_id) {
                rank_indeciso++;
            }
        }

        int pulados = 0;
        char escolhido = 'Z';
        for (char c = 'A'; c <= 'Z'; c++) {
            bool ocupado = false;
            for (int i = 0; i < MAX_PEERS; i++) {
                if (peer_table[i].active && peer_table[i].claimed_id == c) {
                    ocupado = true;
                    break;
                }
            }
            if (!ocupado) {
                if (pulados == rank_indeciso) {
                    escolhido = c;
                    break;
                }
                pulados++;
            }
        }
        my_node_id = escolhido;
        Serial.printf("[ID-P2P] No eleito automaticamente: 'No %c' (MAC=%012llX, pares vizinhos=%d)\n",
                      my_node_id, (unsigned long long)my_mac_id, pares_ativos);
        enviar_anuncio_p2p();
    }
}

static void processar_descoberta_p2p(bool enviar_agora) {
    if (!wifi_conectado) return;
    if (!peer_udp_iniciado) {
        peer_udp.begin(ID_DISCOVERY_PORT);
        peer_udp_iniciado = true;
    }

    bool novo_indeciso_detectado = false;
    int pkt_len = peer_udp.parsePacket();
    while (pkt_len > 0) {
        if (pkt_len <= 32) {
            uint8_t rx_buf[32];
            peer_udp.read(rx_buf, pkt_len);
            if (pkt_len == (int)sizeof(PeerIdPacket)) {
                PeerIdPacket rx;
                memcpy(&rx, rx_buf, sizeof(rx));
                if (rx.magic[0] == 'B' && rx.magic[1] == 'S' && rx.magic[2] == 'I' && rx.magic[3] == 'D' &&
                    rx.mac != my_mac_id) {
                    char cid = (rx.claimed_id >= 'A' && rx.claimed_id <= 'Z') ? (char)rx.claimed_id : 0;
                    int slot = -1;
                    int livre = -1;
                    for (int i = 0; i < MAX_PEERS; i++) {
                        if (peer_table[i].active && peer_table[i].mac == rx.mac) {
                            slot = i;
                            break;
                        }
                        if (!peer_table[i].active && livre < 0) {
                            livre = i;
                        }
                    }
                    if (slot < 0) slot = livre;
                    if (slot >= 0) {
                        peer_table[slot].mac = rx.mac;
                        peer_table[slot].claimed_id = cid;
                        peer_table[slot].last_seen_ms = millis();
                        peer_table[slot].active = true;
                    }
                    if (cid == 0 && my_node_id != 0) {
                        novo_indeciso_detectado = true;
                    }
                }
            } else if (pkt_len == (int)sizeof(BscmCmdPacket)) {
                BscmCmdPacket cmd;
                memcpy(&cmd, rx_buf, sizeof(cmd));
                uint8_t id_atual = (my_node_id != 0) ? (uint8_t)my_node_id : (uint8_t)'A';
                aplicar_comando_bscm(cmd, id_atual, true);
            } else if (pkt_len == (int)sizeof(BssrBeaconPacket)) {
                BssrBeaconPacket bcn;
                memcpy(&bcn, rx_buf, sizeof(bcn));
                if (bcn.magic[0] == 'B' && bcn.magic[1] == 'S' && bcn.magic[2] == 'S' && bcn.magic[3] == 'R' &&
                    bcn.udp_port > 0 && bcn.mqtt_port > 0) {
                    IPAddress srv_ip = peer_udp.remoteIP();
                    if (srv_ip != IPAddress(0, 0, 0, 0)) {
                        char new_ip[24];
                        snprintf(new_ip, sizeof(new_ip), "%u.%u.%u.%u", srv_ip[0], srv_ip[1], srv_ip[2], srv_ip[3]);
                        bool mudou = !server_discovered ||
                                     strcmp(new_ip, runtime_server_ip) != 0 ||
                                     runtime_server_port != bcn.udp_port ||
                                     runtime_mqtt_port != bcn.mqtt_port;
                        if (mudou) {
                            strncpy(runtime_server_ip, new_ip, sizeof(runtime_server_ip) - 1);
                            runtime_server_ip[sizeof(runtime_server_ip) - 1] = '\0';
                            runtime_server_port = bcn.udp_port;
                            runtime_mqtt_port = bcn.mqtt_port;
                            server_discovered = true;
                            force_status_tx = true;
                            mqtt_server_changed = true;
                            Serial.printf("[AUTO-IP] Servidor BackSense encontrado em %s (UDP:%u MQTT:%u Web:%u)\n",
                                          runtime_server_ip, (unsigned)runtime_server_port,
                                          (unsigned)runtime_mqtt_port, (unsigned)bcn.web_port);
                        }
                    }
                }
            }
        } else {
            peer_udp.flush();
        }
        pkt_len = peer_udp.parsePacket();
    }

    uint32_t agora = millis();
    if (enviar_agora || novo_indeciso_detectado || (agora - last_peer_tx_ms) >= PEER_HEARTBEAT_MS) {
        enviar_anuncio_p2p();
    }
}

static void enfileirar_nack_seq(uint32_t seq) {
    for (uint8_t p = nack_q_head; p != nack_q_tail; p = (p + 1) % NACK_QUEUE_CAP) {
        if (nack_req_seqs[p] == seq) {
            return;
        }
    }
    uint8_t next_tail = (nack_q_tail + 1) % NACK_QUEUE_CAP;
    if (next_tail != nack_q_head) {
        nack_req_seqs[nack_q_tail] = seq;
        nack_q_tail = next_tail;
    }
}

static void processar_nack_udp(uint8_t cur_node_id) {
    if (!wifi_conectado || !audio_udp_iniciado) return;
    int pkt_len = udp.parsePacket();
    while (pkt_len > 0) {
        if (pkt_len <= 32) {
            uint8_t rx_buf[32];
            udp.read(rx_buf, pkt_len);
            if (pkt_len == (int)sizeof(BsnkNackPacket)) {
#if ENABLE_NACK_RETX
                if (retx_ring != nullptr) {
                    BsnkNackPacket rx;
                    memcpy(&rx, rx_buf, sizeof(rx));
                    if (rx.magic[0] == 'B' && rx.magic[1] == 'S' && rx.magic[2] == 'N' && rx.magic[3] == 'K' &&
                        rx.node_id == cur_node_id) {
                        for (uint8_t k = 0; k < 8; k++) {
                            if (rx.bitmap & (1u << k)) {
                                enfileirar_nack_seq(rx.seq_start + k);
                            }
                        }
                    }
                }
#endif
            } else if (pkt_len == (int)sizeof(BscmCmdPacket)) {
                BscmCmdPacket cmd;
                memcpy(&cmd, rx_buf, sizeof(cmd));
                aplicar_comando_bscm(cmd, cur_node_id, false);
            }
        } else {
            udp.flush();
        }
        pkt_len = udp.parsePacket();
    }

#if ENABLE_NACK_RETX
    if (retx_ring != nullptr && retx_ring_cap > 0) {
        uint8_t enviados = 0;
        while (nack_q_head != nack_q_tail && enviados < NACK_MAX_RETX_PER_LOOP) {
            uint32_t req_seq = nack_req_seqs[nack_q_head];
            nack_q_head = (nack_q_head + 1) % NACK_QUEUE_CAP;
            uint32_t slot = req_seq & (retx_ring_cap - 1);
            if (retx_valid[slot] && retx_ring[slot].seq == req_seq) {
                udp.beginPacket(runtime_server_ip, runtime_server_port);
                udp.write((const uint8_t*)&retx_ring[slot], audio_packet_wire_bytes(retx_ring[slot]));
                udp.endPacket();
                enviados++;
            }
        }
    }
#endif
}

// Task de rede Wi-Fi UDP e USB Serial (Core 0, junto da pilha LwIP)
void task_rede_serial(void *param) {
    // Buffer estático fora da stack para evitar overflow somado ao LwIP/Serial.printf
    static AudioQueueItem item;

    fec_pkt.magic[0] = 'F';
    fec_pkt.magic[1] = 'E';
    fec_pkt.magic[2] = 'C';
    fec_pkt.magic[3] = '4';
    fec_pkt.inner_proto = runtime_use_adpcm ? 1 : 0;
    fec_pkt.group_len = FEC_GROUP_LEN;
    fec_pkt.sample_rate = SAMPLE_RATE;
    fec_pkt.num_samples = BLOCK_SAMPLES;

    uint32_t last_bsst_ms = 0;
    uint32_t last_mqtt_status_ms = 0;
    uint32_t last_autoip_log_ms = 0;

    while (true) {
        while (Serial.available() > 0) {
            char cmd = Serial.read();
            if (cmd == 'B' || cmd == 'b') MODO_BINARIO_USB = true;
            if (cmd == 'T' || cmd == 't') MODO_BINARIO_USB = false;
        }

        uint8_t id_atual = (my_node_id != 0) ? (uint8_t)my_node_id : (uint8_t)'A';
        if (mqtt_cmd_queue != nullptr) {
            BscmCmdPacket mqtt_cmd;
            while (xQueueReceive(mqtt_cmd_queue, &mqtt_cmd, 0) == pdTRUE) {
                aplicar_comando_bscm(mqtt_cmd, id_atual, false);
            }
        }
        atualizar_botao_boot_p2p(id_atual);
        atualizar_led_rgb_status();

        if (wifi_conectado) {
            if (!audio_udp_iniciado) {
                udp.begin(LOCAL_AUDIO_UDP_PORT);
                audio_udp_iniciado = true;
            }
            // Se o Wi-Fi conectou após o timeout do setup(), escuta os pares antes de assumir ID
            if (p2p_inicial_pendente) {
                p2p_inicial_pendente = false;
                my_node_id = 0;
                uint32_t t_p2p = millis();
                while (wifi_conectado && (millis() - t_p2p) < 600UL) {
                    processar_descoberta_p2p(true);
                    vTaskDelay(pdMS_TO_TICKS(40));
                    atualizar_eleicao_id(false);
                }
                atualizar_eleicao_id(true);
            }
            processar_descoberta_p2p(false);
            atualizar_eleicao_id(true);
            id_atual = (my_node_id != 0) ? (uint8_t)my_node_id : (uint8_t)'A';

            if (!server_discovered || runtime_server_ip[0] == '\0') {
                if (mqtt_client != nullptr) {
                    mqtt_reiniciar_para_novo_id(mqtt_lwt_active_node_id);
                }
                uint32_t agora = millis();
                if ((agora - last_autoip_log_ms) >= 5000UL) {
                    last_autoip_log_ms = agora;
                    Serial.printf("[AUTO-IP] Procurando servidor BackSense na rede (UDP :%u)...\n",
                                  (unsigned)ID_DISCOVERY_PORT);
                }
            } else {
                if (mqtt_server_changed) {
                    mqtt_server_changed = false;
                    if (mqtt_client != nullptr) {
                        mqtt_reiniciar_para_novo_id(mqtt_lwt_active_node_id);
                    }
                }
                if (mqtt_client != nullptr && mqtt_lwt_active_node_id != 0 &&
                    my_node_id != 0 && my_node_id != mqtt_lwt_active_node_id) {
                    mqtt_reiniciar_para_novo_id(mqtt_lwt_active_node_id);
                }
                if (mqtt_client == nullptr && my_node_id != 0) {
                    iniciar_mqtt_cliente();
                }
                if (mqtt_conectado && my_node_id != 0 && my_node_id != mqtt_subscribed_node_id) {
                    mqtt_assinar_e_publicar_id(my_node_id);
                    mqtt_publicar_status(id_atual);
                }
                processar_nack_udp(id_atual);

                uint32_t agora = millis();
                bool status_forcado = force_status_tx;
                if (status_forcado || (agora - last_bsst_ms) >= 500UL) {
                    enviar_status_bsst(id_atual);
                    last_bsst_ms = agora;
                    force_status_tx = false;
                }
                if (mqtt_conectado && (status_forcado || (agora - last_mqtt_status_ms) >= 2000UL)) {
                    mqtt_publicar_status(id_atual);
                    last_mqtt_status_ms = agora;
                }
            }
        }

        if (pending_reboot && (int32_t)(millis() - pending_reboot_at_ms) >= 0) {
            ESP.restart();
        }

        if (xQueueReceive(audio_queue, &item, pdMS_TO_TICKS(45)) != pdTRUE) {
            continue;
        }
        item.pkt.node_id = (my_node_id != 0) ? (uint8_t)my_node_id : (uint8_t)'A';
        size_t wire_len = audio_packet_wire_bytes(item.pkt);
        size_t payload_len = audio_packet_payload_bytes(item.pkt);

#if ENABLE_NACK_RETX
        if (retx_ring != nullptr && retx_ring_cap > 0) {
            uint32_t slot = item.pkt.seq & (retx_ring_cap - 1);
            memcpy(&retx_ring[slot], &item.pkt, wire_len);
            retx_valid[slot] = true;
        }
#endif

        if (wifi_conectado && server_discovered && runtime_server_ip[0] != '\0') {
            udp.beginPacket(runtime_server_ip, runtime_server_port);
            udp.write((const uint8_t*)&item.pkt, wire_len);
            udp.endPacket();

#if ENABLE_FEC_XOR
            uint8_t item_proto = (item.pkt.magic[3] == '5') ? 1 : 0;
            uint32_t gbase = item.pkt.seq & ~(uint32_t)(FEC_GROUP_LEN - 1);
            if (!fec_has_group || fec_pkt.base_seq != gbase || fec_pkt.inner_proto != item_proto) {
                memset(fec_pkt.xor_payload, 0, sizeof(fec_pkt.xor_payload));
                fec_pkt.base_seq = gbase;
                fec_pkt.inner_proto = item_proto;
                fec_count = 0;
                fec_has_group = true;
            }
            const uint8_t* raw_body = ((const uint8_t*)&item.pkt) + AUDIO_HDR_BYTES;
            for (size_t i = 0; i < payload_len; i++) {
                fec_pkt.xor_payload[i] ^= raw_body[i];
            }
            fec_count++;

            if ((item.pkt.seq & (FEC_GROUP_LEN - 1)) == (FEC_GROUP_LEN - 1) && fec_count == FEC_GROUP_LEN) {
                fec_pkt.node_id = item.pkt.node_id;
                // Espaça o envio FEC em ~3 ms quando a fila está livre para suavizar pico RF na linha 3V3
                if (uxQueueMessagesWaiting(audio_queue) == 0) {
                    vTaskDelay(pdMS_TO_TICKS(3));
                }
                udp.beginPacket(runtime_server_ip, runtime_server_port);
                udp.write((const uint8_t*)&fec_pkt, fec_packet_wire_bytes(fec_pkt));
                udp.endPacket();
                fec_has_group = false;
                fec_count = 0;
                processar_nack_udp(item.pkt.node_id);
            }
#endif
        } else if (!wifi_conectado) {
            static uint32_t ultimo_reconnect = 0;
            uint32_t agora = millis();
            if (!wifi_connecting &&
                (agora - ultimo_reconnect) >= 10000UL &&
                (agora - last_wifi_disc_ms) >= 4000UL) {
                ultimo_reconnect = agora;
                if (WiFi.status() != WL_CONNECTED) {
                    WiFi.setTxPower(WIFI_POWER_17dBm);
                    wifi_connecting = true;
                    WiFi.reconnect();
                }
            }
        }

        if (MODO_BINARIO_USB) {
            Serial.write((const uint8_t*)&item.pkt, wire_len);
        } else if (item.pkt.seq % 6 == 0) {
            Serial.printf("M1_Topo_RMS:%.1f\tM2_Direita_RMS:%.1f\tM3_Esquerda_RMS:%.1f\t| Picos: M1=%d M2=%d M3=%d\n",
                          item.rms[0], item.rms[1], item.rms[2],
                          item.peak[0], item.peak[1], item.peak[2]);
        }
    }
}

void setup() {
    Serial.begin(921600);
    delay(1000);

    Serial.println("\n=======================================================");
    Serial.println("  INICIANDO DETECTOR ACUSTICO 3x INMP441 (ESP32-S3)");
    Serial.println("=======================================================");
    pinMode(PIN_BOOT_BUTTON, INPUT_PULLUP);
    set_led_rgb_status(0, 0, 0);
    my_mac_id = ESP.getEfuseMac();
#if AUTO_DISCOVER_SERVER_FIRST
    runtime_server_ip[0] = '\0';
    server_discovered = false;
#else
    strncpy(runtime_server_ip, SERVER_IP, sizeof(runtime_server_ip) - 1);
    runtime_server_ip[sizeof(runtime_server_ip) - 1] = '\0';
    server_discovered = true;
#endif

    // Configura eventos de Wi-Fi para diagnóstico em tempo real
    WiFi.onEvent([](WiFiEvent_t event, WiFiEventInfo_t info) {
        if (event == ARDUINO_EVENT_WIFI_STA_GOT_IP) {
            wifi_conectado = true;
            wifi_connecting = false;
            WiFi.setTxPower(WIFI_TX_POWER);
            Serial.printf("\n[WiFi] Conectado com sucesso! IP do ESP32: %s\n", WiFi.localIP().toString().c_str());
            if (server_discovered && runtime_server_ip[0] != '\0') {
                Serial.printf("[WiFi] Enviando pacotes UDP para %s:%u\n", runtime_server_ip, (unsigned)runtime_server_port);
            } else {
                Serial.printf("[WiFi] Procurando servidor BackSense na rede (UDP :%u)...\n", (unsigned)ID_DISCOVERY_PORT);
            }
        } else if (event == ARDUINO_EVENT_WIFI_STA_DISCONNECTED) {
            wifi_conectado = false;
            wifi_connecting = false;
            last_wifi_disc_ms = millis();
#if AUTO_DISCOVER_SERVER_FIRST
            server_discovered = false;
#endif
            uint8_t reason = info.wifi_sta_disconnected.reason;
            Serial.printf("\n[WiFi] Desconectado! Codigo de motivo: %u (%s)\n",
                          (unsigned)reason, wifi_reason_str(reason));
        }
    });

    if (String(WIFI_SSID) != "SEU_WIFI_AQUI") {
        Serial.println("\n[WiFi] Escaneando redes 2.4GHz disponiveis ao alcance do ESP32...");
        WiFi.persistent(false);
        WiFi.mode(WIFI_STA);
        WiFi.disconnect(true, false);
        delay(150);
        int n = WiFi.scanNetworks();
        Serial.printf("[WiFi] %d redes encontradas:\n", n);

        // Prioriza match exato com melhor RSSI para evitar conectar em repetidores mais fracos
        String target_ssid = WIFI_SSID;
        bool achou_exato = false;
        bool achou_rede = false;
        int melhor_rssi = -999;

        for (int i = 0; i < n; i++) {
            String ssid_lido = WiFi.SSID(i);
            int rssi_lido = WiFi.RSSI(i);
            Serial.printf("  %d: '%s' (Sinal: %d dBm, Ch: %d, Auth: %d)\n",
                          i + 1, ssid_lido.c_str(), rssi_lido, WiFi.channel(i), WiFi.encryptionType(i));

            if (ssid_lido.equalsIgnoreCase(WIFI_SSID)) {
                if (!achou_exato || rssi_lido > melhor_rssi) {
                    target_ssid = ssid_lido;
                    melhor_rssi = rssi_lido;
                    achou_exato = true;
                    achou_rede = true;
                }
            } else if (!achou_exato && ssid_lido.startsWith(WIFI_SSID)) {
                if (rssi_lido > melhor_rssi) {
                    target_ssid = ssid_lido;
                    melhor_rssi = rssi_lido;
                    achou_rede = true;
                }
            }
        }
        if (!achou_rede) {
            Serial.printf("[WiFi] AVISO: Rede '%s' NAO encontrada no scan 2.4GHz (ESP32-S3 nao suporta 5GHz).\n",
                          WIFI_SSID);
        }
        WiFi.scanDelete();

        Serial.printf("[WiFi] Conectando a '%s'...\n", target_ssid.c_str());
        WiFi.setTxPower(WIFI_POWER_17dBm);
        WiFi.setAutoReconnect(true);
        WiFi.setSleep(false);
        wifi_connecting = true;
        WiFi.begin(target_ssid.c_str(), WIFI_PASS);

        uint32_t t0 = millis();
        while (WiFi.status() != WL_CONNECTED && (millis() - t0) < 15000) {
            delay(300);
            Serial.print(".");
        }
        if (WiFi.status() == WL_CONNECTED) {
            wifi_conectado = true;
            WiFi.setTxPower(WIFI_TX_POWER);
            Serial.printf("\n[WiFi] Conectado! IP do ESP32: %s | RSSI: %d dBm | TX Power: %.2f dBm\n",
                          WiFi.localIP().toString().c_str(), WiFi.RSSI(), ((int)WiFi.getTxPower()) * 0.25f);
            Serial.printf("[WiFi] Descobrindo ESP32s na rede (porta %d) para eleicao de ID...\n", ID_DISCOVERY_PORT);
            for (int b = 0; b < 4; b++) {
                processar_descoberta_p2p(true);
                for (int s = 0; s < 15; s++) {
                    delay(20);
                    processar_descoberta_p2p(false);
                }
            }
            atualizar_eleicao_id(true);
#if AUTO_DISCOVER_SERVER_FIRST
            if (!server_discovered) {
                Serial.printf("[AUTO-IP] Procurando servidor BackSense na rede (UDP :%u)...\n",
                              (unsigned)ID_DISCOVERY_PORT);
                uint32_t t_srv = millis();
                while (!server_discovered && (millis() - t_srv) < SERVER_DISCOVERY_SETUP_WAIT_MS) {
                    processar_descoberta_p2p(false);
                    delay(25);
                }
            }
#endif
            if (server_discovered && runtime_server_ip[0] != '\0') {
                Serial.printf("[WiFi] Transmitindo UDP (No %c) para %s:%u\n",
                              my_node_id, runtime_server_ip, (unsigned)runtime_server_port);
            } else {
                Serial.printf("[AUTO-IP] Servidor ainda nao encontrado (No %c); aguardando beacon BSSR em segundo plano...\n",
                              my_node_id);
            }
        } else {
            my_node_id = 'A';
            p2p_inicial_pendente = true;
            Serial.printf("\n[AVISO] Falha ao conectar no Wi-Fi (Status: %d). Usando 'No A' local.\n", WiFi.status());
        }
    }

    configurar_i2s_3_microfones();
    size_t ba = 0, bb = 0;
    ler_bloco_bruto_i2s(&ba, &bb);
    double dc1 = 0, dc2 = 0, dc3 = 0, dc3_dir = 0;
    for (int i = 0; i < BLOCK_SAMPLES; i++) {
        dc1 += (double)(buf_a[i * 2 + 0] >> 15);
        dc2 += (double)(buf_a[i * 2 + 1] >> 15);
        dc3 += (double)(buf_b[i * 2 + 0] >> 15);
        dc3_dir += (double)(buf_b[i * 2 + 1] >> 15);
        aquecer_amostra(buf_a[i * 2 + 0], 0);
        aquecer_amostra(buf_a[i * 2 + 1], 1);
        aquecer_amostra(buf_b[i * 2 + 0], 2);
    }
    Serial.printf("[OK] I2S0=%u/%u B | I2S1=%u/%u B | DC medio (16-bit eq): M1=%.1f M2=%.1f M3=%.1f (DATA_B_Dir=%.1f)\n",
                  (unsigned)ba, (unsigned)sizeof(buf_a), (unsigned)bb, (unsigned)sizeof(buf_b),
                  dc1 / BLOCK_SAMPLES, dc2 / BLOCK_SAMPLES, dc3 / BLOCK_SAMPLES, dc3_dir / BLOCK_SAMPLES);
    Serial.printf("[OK] Taxa: %d Hz | Bloco: %d amostras (DET5=%u B / DET4=%u B) | Ganho: +%.1f dB | Limiter >= %.0f%%\n",
                  SAMPLE_RATE, BLOCK_SAMPLES,
                  (unsigned)(AUDIO_HDR_BYTES + DET5_PAYLOAD_BYTES),
                  (unsigned)(AUDIO_HDR_BYTES + DET4_PAYLOAD_BYTES),
                  AUDIO_GAIN_DB, LIMITER_KNEE * 100.0f);
    Serial.printf("[OK] Passa-Faixa 4a ord: %.0f-%.0f Hz | Notch TX %.1f/%.1f/%.1f Hz (Q=%.0f) + Rede 120/240 Hz (Q=%.0f) + Canc. TX %d am.\n",
                  HPF_CUTOFF_HZ, LPF_CUTOFF_HZ,
                  NOTCH_SPECS[0].freq_hz, NOTCH_SPECS[1].freq_hz, NOTCH_SPECS[2].freq_hz, TX_NOTCH_Q,
                  MAINS_NOTCH_Q, BLOCK_SAMPLES);

    audio_queue = xQueueCreate(AUDIO_QUEUE_LEN, sizeof(AudioQueueItem));
    mqtt_cmd_queue = xQueueCreate(8, sizeof(BscmCmdPacket));
    if (audio_queue == nullptr) {
        Serial.println("[ERRO] Falha ao alocar fila FreeRTOS!");
        return;
    }
    iniciar_mqtt_cliente();

#if ENABLE_NACK_RETX
    if (psramFound()) {
        retx_ring_cap = RETX_RING_LEN;
        retx_ring = (AudioPacket*)ps_malloc(sizeof(AudioPacket) * retx_ring_cap);
    } else {
        // Em SRAM interna, 32 slots (~46 KB) cobrem toda a janela de NACK sem pressionar a heap
        retx_ring_cap = 32;
        retx_ring = (AudioPacket*)malloc(sizeof(AudioPacket) * retx_ring_cap);
        if (retx_ring == nullptr) {
            retx_ring_cap = 16;
            retx_ring = (AudioPacket*)malloc(sizeof(AudioPacket) * retx_ring_cap);
        }
    }
    if (retx_ring != nullptr) {
        memset(retx_valid, 0, sizeof(retx_valid));
        Serial.printf("[OK] Ring buffer NACK (%u pacotes = %u KB %s)\n",
                      (unsigned)retx_ring_cap,
                      (unsigned)((sizeof(AudioPacket) * retx_ring_cap) / 1024),
                      psramFound() ? "PSRAM" : "SRAM");
    } else {
        retx_ring_cap = 0;
        Serial.println("[AVISO] Sem RAM para buffer NACK; seguindo apenas com FEC4.");
    }
#endif

    xTaskCreatePinnedToCore(task_audio_i2s, "AudioI2S", 8192, nullptr, 6, nullptr, 1);
    xTaskCreatePinnedToCore(task_rede_serial, "RedeSerial", 8192, nullptr, 2, nullptr, 0);
    Serial.println("[OK] Tasks Dual-Core iniciadas: I2S+DSP (Core 1) e WiFi/Serial (Core 0)!");
}

void loop() {
    // O trabalho em tempo real roda nas tasks dedicadas (Core 1 e Core 0)
    vTaskDelay(pdMS_TO_TICKS(1000));
}

