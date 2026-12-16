import sys
from gnuradio import gr, blocks, dtv, fft, digital
from gnuradio.fft import window
mode, const, rate, guard, src, dst = sys.argv[1:7]
T = {'2k': dtv.T2k, '8k': dtv.T8k}[mode]
N = {'2k': 2048, '8k': 8192}[mode]
ND = {'2k': 1512, '8k': 6048}[mode]
C = {'qpsk': dtv.MOD_QPSK, '16qam': dtv.MOD_16QAM, '64qam': dtv.MOD_64QAM}[const]
R = {'1/2': dtv.C1_2, '2/3': dtv.C2_3, '3/4': dtv.C3_4, '5/6': dtv.C5_6, '7/8': dtv.C7_8}[rate]
G = {'1/32': dtv.GI_1_32, '1/16': dtv.GI_1_16, '1/8': dtv.GI_1_8, '1/4': dtv.GI_1_4}[guard]
GL = N // int(guard.split('/')[1])
tb = gr.top_block()
s = blocks.file_source(gr.sizeof_char, src, False)
ed = dtv.dvbt_energy_dispersal(1)
rs = dtv.dvbt_reed_solomon_enc(2, 8, 0x11d, 255, 239, 8, 51, 8)
il = dtv.dvbt_convolutional_interleaver(136, 12, 17)
ic = dtv.dvbt_inner_coder(1, ND, C, dtv.NH, R)
bi = dtv.dvbt_bit_inner_interleaver(ND, C, dtv.NH, T)
si = dtv.dvbt_symbol_inner_interleaver(ND, T, 1)
mp = dtv.dvbt_map(ND, C, dtv.NH, T, 1)
ref = dtv.dvbt_reference_signals(gr.sizeof_gr_complex, ND, N, C, dtv.NH, R, dtv.C1_2, G, T, 0, 0)
f = fft.fft_vcc(N, False, window.rectangular(N), True, 1)
cp = digital.ofdm_cyclic_prefixer(N, N + GL, 0, "")
s2v = blocks.stream_to_vector(gr.sizeof_char, 1504)
v2s = blocks.vector_to_stream(gr.sizeof_char, 1632)
v2s2 = blocks.vector_to_stream(gr.sizeof_char, ND)
sink = blocks.file_sink(gr.sizeof_gr_complex, dst)
tb.connect(s, ed, rs, il, ic, bi, si, mp, ref, cp, sink)
tb.run()
